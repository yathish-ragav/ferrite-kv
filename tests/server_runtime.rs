use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[path = "server_runtime/authentication.rs"]
mod authentication;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[path = "server_runtime/persistent.rs"]
mod persistent;

const WAIT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const MAX_LOG_BYTES: u64 = 8 * 1024;
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const ECHO: &[u8] = b"*2\r\n$4\r\nECHO\r\n$4\r\n\0\xff\r\n\r\n";
const ECHO_RESPONSE: &[u8] = b"$4\r\n\0\xff\r\n\r\n";
const SHARD_ERROR: &str = "FerriteKV: configuration error: FERRITE_SHARD_COUNT must be a decimal integer from 1 to 64 without leading zeros";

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
    stderr: TestLog,
}

impl TestServer {
    fn spawn(bind_addr: impl AsRef<OsStr>) -> Self {
        Self::spawn_with_shards(bind_addr, None)
    }

    fn spawn_with_shards(bind_addr: impl AsRef<OsStr>, shard_count: Option<&OsStr>) -> Self {
        Self::configured(bind_addr, shard_count, |_| {})
    }

    fn configured(
        bind_addr: impl AsRef<OsStr>,
        shard_count: Option<&OsStr>,
        configure: impl FnOnce(&mut Command),
    ) -> Self {
        // Redirect to files so neither stream can block on a full pipe.
        let (log, file) = TestLog::create();
        let (stderr, error_file) = TestLog::create();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ferrite-kv"));
        command
            .env("FERRITE_BIND_ADDR", bind_addr)
            .env_remove("FERRITE_SHARD_COUNT")
            .env_remove("FERRITE_AOF_MODE")
            .env_remove("FERRITE_AOF_DIR")
            .env_remove("FERRITE_AOF_POLICY")
            .env_remove("FERRITE_AOF_FORMAT")
            .env_remove("FERRITE_MAX_MEMORY_BYTES")
            .env_remove("FERRITE_EVICTION_POLICY")
            .env_remove("FERRITE_PASSWORD_FILE")
            .env_remove("FERRITE_PASSWORD")
            .env_remove("FERRITE_ALLOW_EXTERNAL")
            // Each test drives a separate child. Bound its runtime workers
            // so concurrent process fixtures do not overload the host.
            .env("TOKIO_WORKER_THREADS", "2")
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stderr(error_file)
            .stdout(file);
        if let Some(count) = shard_count {
            command.env("FERRITE_SHARD_COUNT", count);
        }
        configure(&mut command);
        Self {
            process: TestProcess(command.spawn().unwrap()),
            log,
            stderr,
        }
    }

    fn ready_address(&mut self) -> SocketAddr {
        self.ready_address_with_shards(16)
    }

    fn ready_address_with_shards(&mut self, expected: usize) -> SocketAddr {
        let deadline = Instant::now() + WAIT;
        loop {
            let log = self.log.read();
            if let Some(line) = log
                .split_inclusive('\n')
                .filter(|line| line.ends_with('\n'))
                .find(|line| line.contains("TCP accept loop started"))
            {
                let address = line
                    .split_whitespace()
                    .find_map(|field| field.strip_prefix("address="))
                    .expect("startup event is missing its address");
                assert!(
                    line.split_whitespace()
                        .any(|field| field == "max_connections=256")
                );
                let shards = line
                    .split_whitespace()
                    .find_map(|field| field.strip_prefix("storage_shards="))
                    .expect("startup event is missing its shard count");
                assert_eq!(shards.parse::<usize>().unwrap(), expected, "{line}");
                let address: SocketAddr = address.parse().unwrap();
                assert!(address.ip().is_loopback());
                assert_ne!(address.port(), 0);
                return address;
            }
            assert!(
                self.process.0.try_wait().unwrap().is_none(),
                "server exited before readiness\n{}{}",
                self.log.read(),
                self.stderr.read()
            );
            assert!(
                Instant::now() < deadline,
                "server readiness timed out\n{log}"
            );
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn wait_for_exit(&mut self) -> ExitStatus {
        self.process.wait_for_exit().unwrap().unwrap_or_else(|| {
            panic!(
                "server exit timed out\n{}{}",
                self.log.read(),
                self.stderr.read()
            )
        })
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
    let stderr = rejected_startup(TestServer::spawn(bind_addr));
    assert!(stderr.contains(expected), "{stderr}");
}

fn rejected_startup(mut server: TestServer) -> String {
    let status = server.wait_for_exit();
    let log = server.log.read();
    let stderr = server.stderr.read();
    assert_eq!(status.code(), Some(1), "{log}{stderr}");
    for output in [&log, &stderr] {
        assert!(!output.contains("TCP listener bound"), "{output}");
        assert!(!output.contains("TCP accept loop started"), "{output}");
    }
    stderr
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
fn executable_maintenance_releases_resident_payload_capacity() {
    let mut server = TestServer::spawn("127.0.0.1:0");
    let address = server.ready_address();
    let mut stream = connect(address);

    // Fill the default 64 MiB resident payload limit with 64 pairs of
    // exactly 1 MiB each. Each value fits the wire bulk limit.
    let value = vec![b'x'; 1024 * 1024 - 2];
    for index in 0..64 {
        let mut frame = format!(
            "*3\r\n$3\r\nSET\r\n$2\r\n{index:02}\r\n${}\r\n",
            value.len()
        )
        .into_bytes();
        frame.extend_from_slice(&value);
        frame.extend_from_slice(b"\r\n");
        expect_response(&mut stream, &frame, b"+OK\r\n");
    }
    let insert = b"*3\r\n$3\r\nSET\r\n$3\r\nnew\r\n$0\r\n\r\n";
    let rejected = b"-ERR storage payload limit exceeded\r\n";
    expect_response(&mut stream, insert, rejected);
    expect_response(
        &mut stream,
        b"*3\r\n$6\r\nEXPIRE\r\n$2\r\n00\r\n$1\r\n1\r\n",
        b":1\r\n",
    );

    // Observe admission on another connection without touching the
    // expired resident. Logical expiration alone cannot free this capacity.
    // The observation deadline bounds the test, not maintenance latency.
    let mut observer = connect(address);
    let deadline = Instant::now() + WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "maintenance did not release capacity");
        observer.set_read_timeout(Some(remaining)).unwrap();
        observer.set_write_timeout(Some(remaining)).unwrap();
        observer.write_all(insert).unwrap();
        let mut prefix = [0];
        observer.read_exact(&mut prefix).unwrap();
        if prefix[0] == b'+' {
            let mut tail = [0; 4];
            observer.read_exact(&mut tail).unwrap();
            assert_eq!(&tail, b"OK\r\n");
            break;
        }
        assert_eq!(prefix[0], b'-');
        let mut tail = vec![0; rejected.len() - 1];
        observer.read_exact(&mut tail).unwrap();
        assert_eq!(tail, &rejected[1..]);
        thread::sleep(POLL_INTERVAL);
    }
    expect_response(&mut stream, b"*2\r\n$3\r\nTTL\r\n$2\r\n00\r\n", b":-2\r\n");
    expect_response(&mut stream, b"*2\r\n$3\r\nTTL\r\n$2\r\n01\r\n", b":-1\r\n");
    expect_response(
        &mut stream,
        b"*2\r\n$3\r\nGET\r\n$3\r\nnew\r\n",
        b"$0\r\n\r\n",
    );
    expect_response(&mut stream, b"*1\r\n$6\r\nDBSIZE\r\n", b":64\r\n");
    #[cfg(unix)]
    {
        server.send_signal("-TERM");
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        assert_clean_shutdown(&mut server, "SIGTERM");
    }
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

#[test]
fn rejects_invalid_shard_overrides() {
    for value in ["", "0", "65", "03", "+3", "-3", "3 ", "٣", "invalid"] {
        let server = TestServer::spawn_with_shards("127.0.0.1:0", Some(OsStr::new(value)));
        assert_eq!(
            rejected_startup(server).trim_end(),
            SHARD_ERROR,
            "{value:?}"
        );
    }
}

#[test]
fn rejects_invalid_shard_count_before_binding_an_occupied_port() {
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = TestServer::spawn_with_shards(
        occupied.local_addr().unwrap().to_string(),
        Some(OsStr::new("invalid")),
    );
    assert_eq!(rejected_startup(server).trim_end(), SHARD_ERROR);
}

#[test]
fn rejects_invalid_bind_override_before_invalid_shard_override() {
    for (bind, message) in [
        (
            "invalid-address",
            "FERRITE_BIND_ADDR must be a valid socket address",
        ),
        ("0.0.0.0:0", "non-loopback binding is disabled"),
    ] {
        let server = TestServer::spawn_with_shards(bind, Some(OsStr::new("invalid")));
        assert_eq!(
            rejected_startup(server).trim_end(),
            format!("FerriteKV: configuration error: {message}")
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_non_unicode_shard_configuration() {
    use std::os::unix::ffi::OsStrExt;

    let server = TestServer::spawn_with_shards("127.0.0.1:0", Some(OsStr::from_bytes(b"3\xff")));
    assert_eq!(rejected_startup(server).trim_end(), SHARD_ERROR);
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
    check_shared_storage(server.ready_address());
}

#[test]
fn explicit_shard_counts_are_reported_and_share_storage_across_connections() {
    for count in [1, 3, 4, 16, 64] {
        let value = count.to_string();
        let mut server = TestServer::spawn_with_shards("127.0.0.1:0", Some(OsStr::new(&value)));
        check_shared_storage(server.ready_address_with_shards(count));
    }
}

fn check_shared_storage(address: SocketAddr) {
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
