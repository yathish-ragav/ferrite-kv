//! Private subprocess control and bounded diagnostic capture for owner tests.
use std::{
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{
            net::{UnixListener, UnixStream},
            process::ExitStatusExt,
        },
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

pub(in crate::persistence) const WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(2);
const MESSAGE: usize = 256;
const MESSAGES: usize = 64;
const CONTROL: &str = "FERRITE_TEST_CONTROL";
const CASE: &str = "FERRITE_TEST_CASE";

pub(super) fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "absolute phase deadline"))
}

#[path = "../../../../tests/support/subprocess_output.rs"]
mod subprocess_output;
use subprocess_output::{Drain, LOG_LIMIT};

struct Channel {
    stream: UnixStream,
    received: usize,
    sent: usize,
}

impl Channel {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            received: 0,
            sent: 0,
        }
    }

    fn send(&mut self, message: &str, deadline: Instant) -> io::Result<()> {
        if self.sent + self.received >= MESSAGES
            || message.len() + 1 > MESSAGE
            || message.contains('\n')
        {
            return Err(io::Error::other("control send limit"));
        }
        self.sent += 1;
        let message = format!("{message}\n");
        let mut bytes = message.as_bytes();
        while !bytes.is_empty() {
            self.stream.set_write_timeout(Some(remaining(deadline)?))?;
            let written = self.stream.write(bytes)?;
            if written == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "control send"));
            }
            bytes = &bytes[written..];
        }
        Ok(())
    }

    fn receive(&mut self, deadline: Instant) -> io::Result<String> {
        if self.sent + self.received >= MESSAGES {
            return Err(io::Error::other("control receive limit"));
        }
        let mut bytes = Vec::with_capacity(MESSAGE);
        while bytes.len() < MESSAGE {
            self.stream.set_read_timeout(Some(remaining(deadline)?))?;
            let mut byte = [0];
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("control EOF after {} bytes", bytes.len()),
                    ));
                }
                Ok(_) if byte[0] == b'\n' => {
                    self.received += 1;
                    return String::from_utf8(bytes)
                        .map_err(|_| io::Error::other("invalid control encoding"));
                }
                Ok(_) => bytes.push(byte[0]),
                Err(error) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("control read after {} bytes: {error}", bytes.len()),
                    ));
                }
            }
        }
        Err(io::Error::other("control message exceeds 256 bytes"))
    }
}

// A failed or unwinding cleanup must leave the associated fixture intact.
// The lease is released only after the child has been reaped and diagnostics
// have completed successfully.
struct FixtureLease {
    fixture: super::Temp,
    complete: bool,
}

impl Drop for FixtureLease {
    fn drop(&mut self) {
        if !self.complete {
            self.fixture.preserve();
        }
    }
}

pub(in crate::persistence) struct Process {
    child: Child,
    listener: UnixListener,
    control_dir: FixtureLease,
    fixture: FixtureLease,
    channel: Option<Channel>,
    case: String,
    started: Instant,
    phase: String,
    stdout: Drain,
    stderr: Drain,
    finished: bool,
    control_failed: bool,
    sealed: bool,
}

impl Process {
    pub(in crate::persistence) fn launch(
        fixture: &super::Temp,
        label: &str,
        configure: impl FnOnce(&mut Command),
    ) -> Self {
        let started = Instant::now();
        let case = format!(
            "{}-{label}",
            fixture.0.file_name().unwrap().to_str().unwrap()
        );
        let control_dir = super::Temp::new();
        let address = control_dir.0.join("control");
        let listener = UnixListener::bind(&address).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (stdout, stdout_write) = UnixStream::pair().unwrap();
        let (stderr, stderr_write) = UnixStream::pair().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("FERRITE_")
                && key != "FERRITE_TEST_EXT4_ROOT"
                && key != "FERRITE_TEST_LOCK_TRACE"
            {
                command.env_remove(key);
            }
        }
        command
            .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
            .env_remove("RUST_LOG")
            .env_remove("RUST_TEST_THREADS")
            .env(CONTROL, address)
            .env(CASE, &case)
            .stdin(Stdio::null())
            .stdout(OwnedFd::from(stdout_write))
            .stderr(OwnedFd::from(stderr_write));
        configure(&mut command);
        // Complete fallible drain setup before spawning. From successful
        // spawn onward the Process owns the child and both fixture leases.
        let stdout = Drain::start(stdout);
        let stderr = Drain::start(stderr);
        let fixture = fixture.clone();
        let mut process = Self {
            child: command.spawn().unwrap(),
            listener,
            control_dir: FixtureLease {
                fixture: control_dir,
                complete: false,
            },
            fixture: FixtureLease {
                fixture,
                complete: false,
            },
            channel: None,
            case,
            started,
            phase: String::new(),
            stdout,
            stderr,
            finished: false,
            control_failed: false,
            sealed: false,
        };
        drop(command);
        process.phase("spawned");
        process
    }

    pub(in crate::persistence) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(in crate::persistence) fn phase(&mut self, phase: &str) {
        self.phase = phase.to_owned();
        eprintln!(
            "case={} parent={} child={} phase={} elapsed={:?}",
            self.case,
            std::process::id(),
            self.pid(),
            phase,
            self.started.elapsed()
        );
    }

    pub(in crate::persistence) fn expect(&mut self, phase: &str) -> io::Result<String> {
        let deadline = if self.channel.is_none() {
            self.started + WAIT
        } else {
            Instant::now() + WAIT
        };
        self.expect_until(phase, deadline)
    }

    // A killed peer can reset a Unix socket if the ACK is still unread.
    // Require a write-half-close after the child consumes the terminal ACK.
    // This also makes any extra control message a failure before SIGKILL.
    pub(in crate::persistence) fn expect_terminal(&mut self, phase: &str) -> io::Result<String> {
        let deadline = if self.channel.is_none() {
            self.started + WAIT
        } else {
            Instant::now() + WAIT
        };
        self.expect_terminal_until(phase, deadline)
    }

    fn expect_terminal_until(&mut self, phase: &str, deadline: Instant) -> io::Result<String> {
        let payload = self.expect_until(phase, deadline)?;
        self.phase("terminal acknowledgement");
        let channel = self.channel.as_mut().unwrap();
        let result = (|| {
            channel
                .stream
                .set_read_timeout(Some(remaining(deadline)?))?;
            let mut byte = [0];
            if channel.stream.read(&mut byte)? != 0 {
                return Err(io::Error::other("extra terminal control message"));
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.control_failed = true;
            eprintln!(
                "case={} terminal acknowledgement failed: {error} status={:?}",
                self.case,
                self.child.try_wait()
            );
            return Err(error);
        }
        self.sealed = true;
        Ok(payload)
    }

    fn expect_until(&mut self, phase: &str, deadline: Instant) -> io::Result<String> {
        self.phase(phase);
        let result = self.receive(phase, deadline);
        if let Err(error) = &result {
            self.control_failed = true;
            eprintln!(
                "case={} phase={} remaining={:?} failure={error} child_status={:?}",
                self.case,
                phase,
                deadline.saturating_duration_since(Instant::now()),
                self.child.try_wait()
            );
            self.stdout.report("stdout");
            self.stderr.report("stderr");
        }
        result
    }

    fn receive(&mut self, phase: &str, deadline: Instant) -> io::Result<String> {
        while self.channel.is_none() {
            remaining(deadline)?;
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let credentials = nix::sys::socket::getsockopt(
                        &stream,
                        nix::sys::socket::sockopt::PeerCredentials,
                    )?;
                    if credentials.pid() as u32 != self.pid()
                        || credentials.uid() != nix::unistd::geteuid().as_raw()
                    {
                        return Err(io::Error::other("unexpected control peer credentials"));
                    }
                    self.channel = Some(Channel::new(stream));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(status) = self.child.try_wait()? {
                        return Err(io::Error::other(format!("child exited: {status}")));
                    }
                    thread::sleep(POLL);
                }
                Err(e) => return Err(e),
            }
        }
        let pid = self.pid();
        let channel = self.channel.as_mut().unwrap();
        let occurrence = channel.received + 1;
        let expected = format!("{} {pid} {occurrence} {phase}", self.case);
        let message = channel.receive(deadline)?;
        eprintln!(
            "case={} received={} bytes={} control={message:?}",
            self.case,
            channel.received,
            message.len() + 1
        );
        let Some((identity, payload)) = message.rsplit_once(' ') else {
            return Err(io::Error::other("malformed control message"));
        };
        if identity != expected || payload.is_empty() {
            return Err(io::Error::other(format!(
                "expected {expected}, received {message:?}"
            )));
        }
        // No unsolicited second message can already be pending before ACK.
        channel.stream.set_nonblocking(true)?;
        let mut byte = [0];
        let pending = channel.stream.read(&mut byte);
        channel.stream.set_nonblocking(false)?;
        match pending {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            _ => {
                return Err(io::Error::other(
                    "duplicate, unsolicited message or premature EOF before ACK",
                ));
            }
        }
        channel.send(&format!("{expected} ack"), deadline)?;
        Ok(payload.to_owned())
    }

    pub(in crate::persistence) fn permit(&mut self) {
        let identity = format!("{} {} permit", self.case, self.pid());
        self.channel
            .as_mut()
            .unwrap()
            .send(&identity, Instant::now() + WAIT)
            .unwrap();
    }

    pub(in crate::persistence) fn finish(&mut self, kill: bool) -> io::Result<ExitStatus> {
        self.finish_until(kill, Instant::now() + WAIT)
    }

    pub(in crate::persistence) fn finish_until(
        &mut self,
        kill: bool,
        deadline: Instant,
    ) -> io::Result<ExitStatus> {
        self.phase(if kill { "kill/reap" } else { "reap" });
        if kill
            && self.child.try_wait()?.is_none()
            && let Err(error) = self.child.kill()
            && self.child.try_wait()?.is_none()
        {
            return Err(error);
        }
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                break status;
            }
            remaining(deadline)?;
            thread::sleep(POLL);
        };
        if !self.control_failed
            && !self.sealed
            && let Some(channel) = &mut self.channel
        {
            channel.stream.set_nonblocking(true)?;
            let mut byte = [0];
            match channel.stream.read(&mut byte) {
                Ok(0) => (),
                Ok(_) => return Err(io::Error::other("unsolicited control bytes at child exit")),
                Err(error) => {
                    return Err(io::Error::other(format!(
                        "control channel did not close after reap: {error}"
                    )));
                }
            }
        }
        let stdout = self.stdout.finish(deadline);
        let stderr = self.stderr.finish(deadline);
        stdout?;
        stderr?;
        self.finished = true;
        self.fixture.complete = true;
        self.control_dir.complete = true;
        eprintln!(
            "case={} child={} status={status} elapsed={:?}",
            self.case,
            self.pid(),
            self.started.elapsed()
        );
        self.stdout.report("stdout");
        self.stderr.report("stderr");
        Ok(status)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        eprintln!(
            "case={} cleanup after phase={} status={:?}",
            self.case,
            self.phase,
            self.child.try_wait()
        );
        self.stdout.report("stdout before cleanup");
        self.stderr.report("stderr before cleanup");
        if let Err(error) = self.finish(true) {
            eprintln!("case={} cleanup failure: {error}", self.case);
            assert!(thread::panicking(), "subprocess cleanup failure: {error}");
        }
    }
}

static CHILD_CHANNEL: OnceLock<Mutex<(String, Channel)>> = OnceLock::new();

pub(in crate::persistence) fn connect_child() {
    let case = std::env::var(CASE).unwrap();
    let stream = UnixStream::connect(std::env::var_os(CONTROL).unwrap()).unwrap();
    assert!(
        CHILD_CHANNEL
            .set(Mutex::new((case, Channel::new(stream))))
            .is_ok()
    );
}

pub(in crate::persistence) fn announce(phase: &str, payload: &str) {
    let mut control = CHILD_CHANNEL.get().unwrap().lock().unwrap();
    let (case, channel) = &mut *control;
    let identity = format!("{case} {} {} {phase}", std::process::id(), channel.sent + 1);
    let deadline = Instant::now() + WAIT;
    channel
        .send(&format!("{identity} {payload}"), deadline)
        .unwrap();
    assert_eq!(
        channel.receive(deadline).unwrap(),
        format!("{identity} ack")
    );
}

// The crash parent kills the process while it is waiting here. Other tests
// can explicitly permit the retained descriptor to be closed.
pub(in crate::persistence) fn seal_child() {
    CHILD_CHANNEL
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .1
        .stream
        .shutdown(std::net::Shutdown::Write)
        .unwrap();
}

pub(in crate::persistence) fn await_permit() {
    await_permit_until(Instant::now() + WAIT + WAIT);
}

pub(super) fn await_permit_until(deadline: Instant) {
    let mut control = CHILD_CHANNEL.get().unwrap().lock().unwrap();
    let (case, channel) = &mut *control;
    let expected = format!("{case} {} permit", std::process::id());
    assert_eq!(channel.receive(deadline).unwrap(), expected);
}

#[test]
fn synthetic_control_protocol_and_cleanup() {
    const MODE: &str = "FERRITE_TEST_HARNESS_MODE";
    if let Ok(mode) = std::env::var(MODE) {
        if mode == "exit" {
            std::process::exit(17);
        }
        connect_child();
        if mode == "terminal" {
            announce("checkpoint", "ok");
            seal_child();
            await_permit();
            return;
        }
        if mode == "success" {
            announce("ready", "ok");
            // Exercise concurrent draining with output larger than either cap.
            std::io::stdout()
                .write_all(&vec![b'o'; LOG_LIMIT + 1])
                .unwrap();
            std::io::stderr()
                .write_all(&vec![b'e'; LOG_LIMIT + 1])
                .unwrap();
            announce("checkpoint", "ok");
            await_permit();
            return;
        }
        let mut control = CHILD_CHANNEL.get().unwrap().lock().unwrap();
        let (case, channel) = &mut *control;
        let identity = format!("{case} {} 1 ready ok\n", std::process::id());
        let bytes = match mode.as_str() {
            "malformed" => b"\xff\n".to_vec(),
            "wrong-case" => format!("wrong {} 1 ready ok\n", std::process::id()).into_bytes(),
            "wrong-pid" => format!("{case} 0 1 ready ok\n").into_bytes(),
            "wrong-occurrence" => {
                format!("{case} {} 2 ready ok\n", std::process::id()).into_bytes()
            }
            "wrong-phase" => {
                format!("{case} {} 1 checkpoint ok\n", std::process::id()).into_bytes()
            }
            "duplicate" => identity.repeat(2).into_bytes(),
            "oversize" => vec![b'x'; MESSAGE + 1],
            "eof" => {
                channel.stream.shutdown(std::net::Shutdown::Write).unwrap();
                return;
            }
            "partial-eof" => {
                channel.stream.write_all(b"partial").unwrap();
                channel.stream.shutdown(std::net::Shutdown::Write).unwrap();
                return;
            }
            "unread-ack" => {
                channel.stream.write_all(&identity.into_bytes()).unwrap();
                thread::park_timeout(WAIT + WAIT);
                return;
            }
            "missing" => {
                drop(control);
                announce("stalled", "ok");
                thread::park_timeout(WAIT + WAIT);
                return;
            }
            "fragmented" => {
                for byte in identity.bytes() {
                    channel.stream.write_all(&[byte]).unwrap();
                }
                assert_eq!(
                    channel.receive(Instant::now() + WAIT).unwrap(),
                    identity.trim_end().replace(" ok", " ack")
                );
                return;
            }
            _ => panic!("unknown synthetic mode"),
        };
        channel.stream.write_all(&bytes).unwrap();
        thread::park_timeout(WAIT + WAIT);
        panic!("negative control child escaped cleanup");
    }
    let tmp = super::Temp::new();
    let launch = |mode| {
        Process::launch(&tmp, mode, |command| {
            command.env(MODE, mode);
        })
    };
    let mut child = launch("success");
    assert_eq!(child.expect("ready").unwrap(), "ok");
    assert_eq!(child.expect("checkpoint").unwrap(), "ok");
    child.permit();
    assert!(child.finish(false).unwrap().success());
    for drain in [&child.stdout, &child.stderr] {
        let output = drain.capture.lock().unwrap();
        assert_eq!(output.bytes.len(), LOG_LIMIT);
        assert!(output.truncated && output.eof);
    }
    let mut terminal = launch("terminal");
    assert_eq!(terminal.expect_terminal("checkpoint").unwrap(), "ok");
    assert_eq!(
        terminal.finish(true).unwrap().signal(),
        Some(nix::libc::SIGKILL)
    );
    let mut unread = launch("unread-ack");
    let error = unread
        .expect_terminal_until("ready", Instant::now() + Duration::from_secs(1))
        .unwrap_err();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    assert_eq!(unread.phase, "terminal acknowledgement");
    assert!(!unread.sealed);
    assert_eq!(
        unread.finish(true).unwrap().signal(),
        Some(nix::libc::SIGKILL)
    );
    let mut fragmented = launch("fragmented");
    assert_eq!(fragmented.expect("ready").unwrap(), "ok");
    assert!(fragmented.finish(false).unwrap().success());
    for (mode, expected) in [
        ("malformed", "invalid control encoding"),
        ("wrong-case", "expected"),
        ("wrong-pid", "expected"),
        ("wrong-occurrence", "expected"),
        ("wrong-phase", "expected"),
        ("duplicate", "duplicate"),
        ("oversize", "exceeds 256"),
        ("eof", "control EOF"),
        ("partial-eof", "control EOF after 7 bytes"),
        ("exit", "child exited"),
    ] {
        let mut child = launch(mode);
        let error = child.expect("ready").unwrap_err();
        assert!(error.to_string().contains(expected), "{mode}: {error}");
        child.finish(true).unwrap();
    }
    let mut missing = launch("missing");
    assert_eq!(missing.expect("stalled").unwrap(), "ok");
    let error = missing
        .expect_until("ready", Instant::now() + Duration::from_millis(500))
        .unwrap_err();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    assert_eq!(
        missing.finish(true).unwrap().signal(),
        Some(nix::libc::SIGKILL)
    );
    // Panic cleanup must reap the exact owned child.
    let mut pid = 0;
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut child = launch("missing");
            pid = child.pid();
            child.phase("injected parent panic");
            panic!("injected parent panic");
        }))
        .is_err()
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn control_caps_and_cleanup_failure_are_reported() {
    let (read, mut write) = UnixStream::pair().unwrap();
    let mut channel = Channel::new(read);
    for _ in 0..MESSAGES {
        write.write_all(b"x\n").unwrap();
    }
    for _ in 0..MESSAGES {
        assert_eq!(channel.receive(Instant::now() + WAIT).unwrap(), "x");
    }
    assert!(
        channel
            .receive(Instant::now() + WAIT)
            .unwrap_err()
            .to_string()
            .contains("limit")
    );
    let (read, write) = UnixStream::pair().unwrap();
    let mut drain = Drain::start(read);
    assert_eq!(
        drain.finish(Instant::now()).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(drain.finish(Instant::now() + WAIT).is_err());
    drop(write);
}

#[test]
fn fixture_lease_survives_parent_drop_and_preserves_failed_cleanup() {
    const MODE: &str = "FERRITE_TEST_FIXTURE_LEASE";
    if std::env::var_os(MODE).is_some() {
        connect_child();
        announce("ready", "ok");
        seal_child();
        await_permit();
        return;
    }
    for fail in [false, true] {
        let tmp = super::Temp::new();
        let path = tmp.0.clone();
        let mut process = Process::launch(&tmp, "fixture-lease", |command| {
            command.env(MODE, "1");
        });
        let control_path = process.control_dir.fixture.0.clone();
        assert_eq!(process.expect_terminal("ready").unwrap(), "ok");
        let pid = process.pid();
        drop(tmp);
        assert!(path.is_dir());
        assert!(process.child.try_wait().unwrap().is_none());
        if fail {
            process.permit();
            // Reap first, then inject a control peer which cannot close.
            // Cleanup must report its failure and preserve both fixtures.
            let deadline = Instant::now() + WAIT;
            while process.child.try_wait().unwrap().is_none() {
                remaining(deadline).unwrap();
                thread::sleep(POLL);
            }
            let (read, _held_writer) = UnixStream::pair().unwrap();
            process.channel = Some(Channel::new(read));
            process.sealed = false;
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(process))).is_err()
            );
            assert!(path.is_dir() && control_path.is_dir());
            assert!(!Path::new(&format!("/proc/{pid}")).exists());
            // The artificial failure is fully accounted for and the child
            // is reaped, so remove only these test-owned fixtures.
            std::fs::remove_dir_all(&path).unwrap();
            std::fs::remove_dir_all(&control_path).unwrap();
        } else {
            drop(process);
            assert!(!Path::new(&format!("/proc/{pid}")).exists());
            assert!(!path.exists() && !control_path.exists());
        }
    }
}
