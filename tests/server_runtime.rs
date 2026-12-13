use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WAIT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_LOG_BYTES: u64 = 8 * 1024;
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const ECHO: &[u8] = b"*2\r\n$4\r\nECHO\r\n$4\r\n\0\xff\r\n\r\n";
const ECHO_RESPONSE: &[u8] = b"$4\r\n\0\xff\r\n\r\n";

struct TestProcess(Child);

impl TestProcess {
    fn wait_for_exit(&mut self) -> io::Result<Option<ExitStatus>> {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = self.0.try_wait()?;
            if status.is_some() || Instant::now() >= deadline {
                return Ok(status);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for TestProcess {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        // The child may exit on its own between try_wait and kill.
        let _ = self.0.kill();
        if !matches!(self.wait_for_exit(), Ok(Some(_))) {
            eprintln!("could not reap test process {}", self.0.id());
        }
    }
}

struct TestLog(PathBuf);

impl TestLog {
    fn create() -> (Self, File) {
        static NEXT_LOG: AtomicUsize = AtomicUsize::new(0);
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().join(format!(
            "ferrite-kv-runtime-{}-{}-{}.log",
            std::process::id(),
            stamp.as_nanos(),
            NEXT_LOG.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .append(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        (Self(path), file)
    }

    fn read(&self) -> String {
        let mut bytes = Vec::new();
        File::open(&self.0)
            .unwrap()
            .take(MAX_LOG_BYTES + 1)
            .read_to_end(&mut bytes)
            .unwrap();
        assert!(
            bytes.len() as u64 <= MAX_LOG_BYTES,
            "test log grew too large"
        );
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Drop for TestLog {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct TestServer {
    process: TestProcess,
    log: TestLog,
}

impl TestServer {
    fn spawn(bind_addr: impl AsRef<OsStr>) -> Self {
        // Redirect to a file so neither stream can block on a full pipe.
        let (log, file) = TestLog::create();
        let process = Command::new(env!("CARGO_BIN_EXE_ferrite-kv"))
            .env("FERRITE_BIND_ADDR", bind_addr)
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stderr(file.try_clone().unwrap())
            .stdout(file)
            .spawn()
            .unwrap();
        Self {
            process: TestProcess(process),
            log,
        }
    }

    fn ready_address(&mut self) -> SocketAddr {
        let deadline = Instant::now() + WAIT;
        loop {
            let log = self.log.read();
            if let Some(address) = log
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'))
                .find(|line| line.contains("TCP accept loop started"))
                .and_then(|line| {
                    line.split_whitespace()
                        .find_map(|field| field.strip_prefix("address="))
                })
            {
                let address: SocketAddr = address.parse().unwrap();
                assert!(address.ip().is_loopback());
                assert_ne!(address.port(), 0);
                return address;
            }
            assert!(
                self.process.0.try_wait().unwrap().is_none(),
                "server exited before readiness\n{}",
                self.log.read()
            );
            assert!(
                Instant::now() < deadline,
                "server readiness timed out\n{log}"
            );
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        self.process
            .wait_for_exit()
            .unwrap()
            .unwrap_or_else(|| panic!("server exit timed out\n{}", self.log.read()))
    }

    #[cfg(unix)]
    fn send_signal(&self, signal: &str) {
        let mut utility = TestProcess(
            Command::new("kill")
                .args([signal, &self.process.0.id().to_string()])
                .spawn()
                .unwrap(),
        );
        let status = utility
            .wait_for_exit()
            .unwrap()
            .expect("kill utility timed out");
        assert!(status.success(), "kill {signal} failed with {status}");
    }
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&address, WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_write_timeout(Some(WAIT)).unwrap();
    stream
}

fn expect_response(stream: &mut TcpStream, request: &[u8], expected: &[u8]) {
    stream.write_all(request).unwrap();
    let mut actual = vec![0; expected.len()];
    stream.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}

fn expect_startup_error(bind_addr: impl AsRef<OsStr>, expected: &str) {
    let mut server = TestServer::spawn(bind_addr);
    let status = server.wait_for_exit();
    let log = server.log.read();
    assert_eq!(status.code(), Some(1), "{log}");
    assert!(log.contains(expected), "{log}");
    assert!(!log.contains("TCP listener bound"), "{log}");
}

#[test]
fn starts_on_an_ephemeral_port_and_answers_ping() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let mut stream = connect(server.ready_address());
    expect_response(&mut stream, PING, PONG);
}

#[test]
fn echo_preserves_binary_payloads() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let mut stream = connect(server.ready_address());
    expect_response(&mut stream, ECHO, ECHO_RESPONSE);
}

#[test]
fn pipelined_responses_remain_ordered() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let mut stream = connect(server.ready_address());
    expect_response(
        &mut stream,
        &[PING, ECHO, PING].concat(),
        &[PONG, ECHO_RESPONSE, PONG].concat(),
    );
}

#[test]
fn rejects_malformed_bind_configuration() {
    expect_startup_error(
        "invalid-address",
        "FERRITE_BIND_ADDR must be a valid socket address",
    );
}

#[test]
fn rejects_empty_bind_configuration() {
    expect_startup_error("", "FERRITE_BIND_ADDR must be a valid socket address");
}

#[cfg(unix)]
#[test]
fn rejects_non_unicode_bind_configuration() {
    use std::os::unix::ffi::OsStrExt;

    expect_startup_error(
        OsStr::from_bytes(b"127.0.0.1:\xff"),
        "FERRITE_BIND_ADDR must be a valid socket address",
    );
}

#[test]
fn rejects_non_loopback_bind_configuration() {
    expect_startup_error("0.0.0.0:0", "non-loopback binding is disabled");
}

#[test]
fn reports_occupied_port_as_a_startup_error() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    expect_startup_error(occupied.local_addr().unwrap().to_string(), "I/O error");
}

#[cfg(unix)]
#[test]
fn sigint_initiates_successful_shutdown() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    server.ready_address();
    server.send_signal("-INT");
    assert_clean_shutdown(&mut server, "SIGINT");
}

#[cfg(unix)]
#[test]
fn sigterm_closes_the_idle_connection_and_listening_socket() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let address = server.ready_address();
    let mut stream = connect(address);
    // The response confirms that the connection handler is running.
    expect_response(&mut stream, PING, PONG);

    server.send_signal("-TERM");
    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    assert_clean_shutdown(&mut server, "SIGTERM");
    let error = TcpStream::connect_timeout(&address, WAIT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
}

#[cfg(unix)]
fn assert_clean_shutdown(server: &mut TestServer, signal: &str) {
    let status = server.wait_for_exit();
    let log = server.log.read();
    assert!(status.success(), "{status}\n{log}");
    assert!(
        log.lines()
            .any(|line| { line.contains("FerriteKV shutdown initiated") && line.contains(signal) }),
        "{log}"
    );
    assert!(log.contains("FerriteKV shutdown complete"), "{log}");
}

#[test]
fn binary_shares_writes_overwrites_and_deletes_across_connections() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let address = server.ready_address();
    let mut first = connect(address);
    let mut second = connect(address);
    let get = b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n";
    expect_response(
        &mut first,
        b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n",
        b"+OK\r\n",
    );
    expect_response(&mut second, get, b"$1\r\nv\r\n");
    expect_response(
        &mut second,
        b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nw\r\n",
        b"+OK\r\n",
    );
    drop(second);
    expect_response(&mut first, get, b"$1\r\nw\r\n");
    let mut third = connect(address);
    expect_response(&mut third, get, b"$1\r\nw\r\n");
    expect_response(
        &mut third,
        b"*3\r\n$6\r\nEXISTS\r\n$1\r\nk\r\n$1\r\nk\r\n",
        b":2\r\n",
    );
    expect_response(&mut first, b"*2\r\n$3\r\nDEL\r\n$1\r\nk\r\n", b":1\r\n");
    expect_response(&mut third, get, b"$-1\r\n");
    expect_response(&mut third, b"*1\r\n$6\r\nDBSIZE\r\n", b":0\r\n");
}
