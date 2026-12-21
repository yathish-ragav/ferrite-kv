use super::{persistent::Database, *};
use ferrite_kv::persistence::{Effect, Metadata, decode_record};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
};

const SECRET: [u8; 64] = [b'a'; 64];
const ROTATED: [u8; 64] = [b'b'; 64];
const NOAUTH: &[u8] = b"-NOAUTH Authentication required.\r\n";
const WRONG: &[u8] = b"-WRONGPASS invalid username-password pair\r\n";
const AUTH_ARITY: &[u8] = b"-ERR wrong number of arguments for AUTH\r\n";
const QUIT_ARITY: &[u8] = b"-ERR wrong number of arguments for QUIT\r\n";
const PROTOCOL: &[u8] = b"-ERR protocol error\r\n";
const OK: &[u8] = b"+OK\r\n";
const SECURITY_ERROR: &str = "FerriteKV: configuration error: invalid security configuration\n";

struct PasswordFile {
    dir: PathBuf,
    path: PathBuf,
}

impl PasswordFile {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ferrite-private-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("private-path-sentinel");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(&SECRET)
            .unwrap();
        Self { dir, path }
    }
}

impl Drop for PasswordFile {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn request(args: &[&[u8]]) -> Vec<u8> {
    let mut wire = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        wire.extend(format!("${}\r\n", arg.len()).bytes());
        wire.extend_from_slice(arg);
        wire.extend_from_slice(b"\r\n");
    }
    wire
}

fn auth(candidate: &[u8]) -> Vec<u8> {
    request(&[b"aUtH", candidate])
}

fn server(
    password: Option<&PasswordFile>,
    backend: Option<(&Database, &str)>,
    mode: &str,
    configure: impl FnOnce(&mut Command),
) -> TestServer {
    let server = TestServer::configured("127.0.0.1:0", None, |cmd| {
        if let Some(password) = password {
            cmd.env("FERRITE_PASSWORD_FILE", &password.path);
        }
        if let Some((db, policy)) = backend {
            cmd.env("FERRITE_AOF_DIR", &db.0)
                .env("FERRITE_AOF_MODE", mode)
                .env("FERRITE_AOF_POLICY", policy);
        }
        configure(cmd);
    });
    match backend {
        Some((db, _)) => server.with_database(db),
        None => server,
    }
}

fn ready(server: &mut TestServer) -> SocketAddr {
    let deadline = Instant::now() + WAIT;
    loop {
        let log = server.log.read();
        if let Some(line) = log
            .split_inclusive('\n')
            .find(|line| line.ends_with('\n') && line.contains("TCP accept loop started"))
        {
            let address = line
                .split_whitespace()
                .find_map(|field| field.strip_prefix("address="))
                .unwrap()
                .parse::<SocketAddr>()
                .unwrap();
            assert!(address.ip().is_loopback());
            return address;
        }
        assert!(
            server.process.0.try_wait().unwrap().is_none(),
            "authenticated server failed to start"
        );
        assert!(
            Instant::now() < deadline,
            "authenticated server readiness timed out"
        );
        thread::sleep(POLL_INTERVAL);
    }
}

fn check_redacted(server: &TestServer) {
    for output in [server.log.read(), server.stderr.read()] {
        for sentinel in [
            &SECRET[..],
            &ROTATED[..],
            b"private-path-sentinel",
            b"candidate-payload-sentinel",
        ] {
            assert!(
                !output
                    .as_bytes()
                    .windows(sentinel.len())
                    .any(|bytes| bytes == sentinel),
                "credential or payload in diagnostics"
            );
        }
    }
}

fn stop(mut server: TestServer) {
    server.send_signal("-TERM");
    let status = server.wait_for_exit();
    assert!(status.success(), "security server shutdown failed");
    assert!(server.log.read().contains("FerriteKV shutdown complete"));
    check_redacted(&server);
}

fn rejected(mut server: TestServer) {
    assert_eq!(server.wait_for_exit().code(), Some(1));
    assert!(
        server.stderr.read() == SECURITY_ERROR,
        "unexpected security configuration diagnostic"
    );
    assert!(!server.log.read().contains("TCP listener bound"));
    assert!(!server.log.read().contains("TCP accept loop started"));
    check_redacted(&server);
}

fn exchange(stream: &mut TcpStream, wire: &[u8], expected: &[u8]) {
    stream.write_all(wire).unwrap();
    let mut actual = vec![0; expected.len()];
    stream.read_exact(&mut actual).unwrap();
    assert!(actual == expected, "unexpected authentication wire reply");
}

fn closed(stream: &mut TcpStream) {
    let result = stream.read(&mut [0]);
    assert!(
        matches!(result, Ok(0))
            || result.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionReset),
        "terminal connection remained open"
    );
}

fn each_backend(mut test: impl FnMut(SocketAddr)) {
    let password = PasswordFile::new();
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        let db = policy.map(|_| Database::new());
        let mut server = server(
            Some(&password),
            db.as_ref().zip(policy),
            "initialize",
            |_| {},
        );
        test(ready(&mut server));
        stop(server);
    }
}

#[test]
fn authorization_precedence_and_binary_candidates_on_every_backend() {
    each_backend(|address| {
        let fixtures: &[&[&[u8]]] = &[
            &[b"PING"],
            &[b"ECHO", b"candidate-payload-sentinel"],
            &[b"SET", b"k", b"v"],
            &[b"GET", b"k"],
            &[b"DEL", b"k"],
            &[b"EXISTS", b"k"],
            &[b"DBSIZE"],
            &[b"EXPIRE", b"k", b"invalid"],
            &[b"TTL", b"k"],
            &[b"GET"],
            &[b"SET", b"k", b"v", b"NX"],
            &[b"HELLO", b"3", b"AUTH", &SECRET],
            &[b"INFO"],
            &[b"COMMAND"],
            &[b"CONFIG", b"GET", b"requirepass"],
            &[],
            &[b""],
            &[b"\0\xff"],
            &[b"aUtH\0", &SECRET],
            &[b"candidate-payload-sentinel"],
        ];
        for args in fixtures {
            let mut socket = connect(address);
            exchange(&mut socket, &request(args), NOAUTH);
            exchange(&mut socket, &auth(&SECRET), OK);
            exchange(&mut socket, PING, PONG);
        }

        let mut candidates = vec![
            vec![],
            vec![b'a'; 63],
            vec![b'a'; 65],
            vec![b'a'; 1024],
            b"\0\xff\r\n".to_vec(),
        ];
        for index in [0, 32, 63] {
            let mut candidate = SECRET;
            candidate[index] = 0xff;
            candidates.push(candidate.to_vec());
        }
        for candidate in candidates {
            let mut socket = connect(address);
            exchange(&mut socket, &auth(&candidate), WRONG);
            exchange(&mut socket, &auth(&SECRET), OK);
        }

        let mut socket = connect(address);
        exchange(
            &mut socket,
            &request(&[b"AUTH", b"default", &SECRET]),
            AUTH_ARITY,
        );
        exchange(&mut socket, &auth(&SECRET), OK);
        for (args, expected) in [
            (
                &[b"GET".as_slice()][..],
                b"-ERR wrong number of arguments for GET\r\n".as_slice(),
            ),
            (&[][..], b"-ERR empty request\r\n"),
            (
                &[b"INFO".as_slice(), b"unknown"][..],
                b"-ERR unsupported command\r\n",
            ),
            (
                &[b"EXPIRE".as_slice(), b"k", b"x"][..],
                b"-ERR value is not an integer or out of range\r\n",
            ),
        ] {
            exchange(&mut socket, &request(args), expected);
        }
        // All nine commands preserve their ordinary wire semantics after AUTH.
        let commands: &[(&[&[u8]], &[u8])] = &[
            (&[b"PING"], PONG),
            (&[b"ECHO", b"\0\xff"], b"$2\r\n\0\xff\r\n"),
            (&[b"SET", b"k", b"v"], OK),
            (&[b"GET", b"k"], b"$1\r\nv\r\n"),
            (&[b"EXISTS", b"k", b"k"], b":2\r\n"),
            (&[b"DBSIZE"], b":1\r\n"),
            (&[b"TTL", b"k"], b":-1\r\n"),
            (&[b"EXPIRE", b"k", b"0"], b":1\r\n"),
            (&[b"DEL", b"k"], b":0\r\n"),
        ];
        for (args, expected) in commands {
            exchange(&mut socket, &request(args), expected);
        }
    });
}

#[test]
fn fragmented_and_coalesced_login_and_terminal_suffixes_on_every_backend() {
    each_backend(|address| {
        let login = auth(&SECRET);
        for split in 0..=login.len() {
            let mut socket = connect(address);
            socket.write_all(&login[..split]).unwrap();
            exchange(
                &mut socket,
                &[&login[split..], PING].concat(),
                &[OK, PONG].concat(),
            );
        }
        let key = b"k\0\xff";
        let original = b"old\0\xff";
        let mut authorized = connect(address);
        exchange(
            &mut authorized,
            &[login.clone(), request(&[b"SET", key, original])].concat(),
            &[OK, OK].concat(),
        );
        let mut pending = connect(address);
        let get = request(&[b"GET", key]);
        exchange(
            &mut pending,
            &[
                get.clone(),
                auth(b"wrong"),
                request(&[b"SET", key, b"denied"]),
                login.clone(),
                get.clone(),
            ]
            .concat(),
            &[NOAUTH, WRONG, NOAUTH, OK, b"$5\r\nold\0\xff\r\n"].concat(),
        );
        let value = vec![0xfe; 8 * 1024];
        let mut fresh = connect(address);
        exchange(
            &mut fresh,
            &[
                login.clone(),
                request(&[b"SET", key, &value]),
                get.clone(),
                login.clone(),
            ]
            .concat(),
            &[OK, OK, b"$8192\r\n", &value, b"\r\n", OK].concat(),
        );
        exchange(
            &mut fresh,
            &[auth(b"wrong"), request(&[b"SET", key, b"denied"])].concat(),
            WRONG,
        );
        closed(&mut fresh);
        exchange(
            &mut authorized,
            &get,
            &[b"$8192\r\n".as_slice(), &value, b"\r\n"].concat(),
        );
        exchange(&mut connect(address), &get, NOAUTH);

        for prefix in [request(&[b"QUIT"]), request(&[b"AUTH"]), auth(b"wrong")] {
            let mut socket = connect(address);
            if prefix == request(&[b"QUIT"]) {
                exchange(
                    &mut socket,
                    &[prefix, login.clone(), request(&[b"DEL", key])].concat(),
                    OK,
                );
            } else {
                exchange(&mut socket, &login, OK);
                let expected = if prefix == request(&[b"AUTH"]) {
                    AUTH_ARITY
                } else {
                    WRONG
                };
                exchange(
                    &mut socket,
                    &[prefix, request(&[b"DEL", key])].concat(),
                    expected,
                );
            }
            closed(&mut socket);
        }
        exchange(
            &mut authorized,
            &get,
            &[b"$8192\r\n".as_slice(), &value, b"\r\n"].concat(),
        );
    });
}

#[test]
fn pending_budget_thresholds_and_quit_on_every_backend() {
    each_backend(|address| {
        let login = auth(&SECRET);
        let wrong = auth(b"wrong");
        let arity = request(&[b"AUTH"]);
        let quit_bad = request(&[b"QUIT", b"extra"]);
        let quit = request(&[b"qUiT"]);
        for (denials, replies) in [
            (
                [wrong.clone(), arity.clone(), wrong.clone()].concat(),
                [WRONG, AUTH_ARITY, WRONG].concat(),
            ),
            (PING.repeat(8), NOAUTH.repeat(8)),
            (
                [
                    PING.repeat(5),
                    wrong.clone(),
                    quit_bad.clone(),
                    arity.clone(),
                ]
                .concat(),
                [
                    NOAUTH.repeat(5),
                    WRONG.to_vec(),
                    QUIT_ARITY.to_vec(),
                    AUTH_ARITY.to_vec(),
                ]
                .concat(),
            ),
        ] {
            let mut socket = connect(address);
            exchange(
                &mut socket,
                &[denials, login.clone(), PING.to_vec()].concat(),
                &replies,
            );
            closed(&mut socket);
        }
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[
                PING.repeat(4),
                wrong,
                arity,
                quit_bad.clone(),
                login,
                PING.to_vec(),
                quit_bad,
                quit.clone(),
                PING.to_vec(),
            ]
            .concat(),
            &[
                NOAUTH.repeat(4),
                WRONG.to_vec(),
                AUTH_ARITY.to_vec(),
                QUIT_ARITY.to_vec(),
                OK.to_vec(),
                PONG.to_vec(),
                QUIT_ARITY.to_vec(),
                OK.to_vec(),
            ]
            .concat(),
        );
        closed(&mut socket);
        exchange(&mut connect(address), &quit, OK);
    });
}

#[test]
fn exact_pending_and_normal_framing_limits_on_every_backend() {
    each_backend(|address| {
        let login = auth(&SECRET);
        let exact = request(&[&[b'a'; 1024], &[b'a'; 1024], &[b'a'; 1024], &[b'a'; 985]]);
        assert_eq!(exact.len(), 4096);
        for wire in [
            exact.clone(),
            request(&[b"x", &[b'x'; 1024]]),
            request(&[b"x".as_slice(); 64]),
            format!("*{:029}\r\n", 0).into_bytes(),
        ] {
            let mut socket = connect(address);
            exchange(
                &mut socket,
                &[wire, login.clone(), PING.to_vec()].concat(),
                &[NOAUTH, OK, PONG].concat(),
            );
        }
        for wire in [
            request(&[&[b'a'; 1024], &[b'a'; 1024], &[b'a'; 1024], &[b'a'; 986]]),
            b"*2\r\n$4\r\nAUTH\r\n$1025\r\n".to_vec(),
            b"*65\r\n".to_vec(),
            format!("*{:030}\r\n", 0).into_bytes(),
            b"*1\r\n$-1\r\n".to_vec(),
            b"PING\r\n".to_vec(),
            b"*99999999999999999999999999999\r\n".to_vec(),
            b"*1\r\n$1\r\nx!\n".to_vec(),
        ] {
            let mut socket = connect(address);
            exchange(&mut socket, &[wire, login.clone()].concat(), PROTOCOL);
            closed(&mut socket);
        }
        let mut socket = connect(address);
        socket.write_all(&login[..login.len() - 1]).unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        closed(&mut socket);

        let mut socket = connect(address);
        exchange(&mut socket, &login, OK);
        exchange(&mut socket, &auth(&vec![b'a'; 1024 * 1024]), WRONG);
        closed(&mut socket);
        let mut socket = connect(address);
        exchange(&mut socket, &login, OK);
        exchange(&mut socket, b"*2\r\n$4\r\nAUTH\r\n$1048577\r\n", PROTOCOL);
        closed(&mut socket);
    });
}

#[test]
fn disabled_mode_auth_and_quit_on_every_backend() {
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        let db = policy.map(|_| Database::new());
        let mut server = server(None, db.as_ref().zip(policy), "initialize", |_| {});
        let mut socket = connect(ready(&mut server));
        exchange(
            &mut socket,
            &auth(&SECRET),
            b"-ERR AUTH called without a password set\r\n",
        );
        exchange(&mut socket, &request(&[b"AUTH"]), AUTH_ARITY);
        exchange(
            &mut socket,
            &auth(&vec![b'a'; 1024 * 1024]),
            b"-ERR AUTH called without a password set\r\n",
        );
        exchange(&mut socket, &request(&[b"QUIT", b"x"]), QUIT_ARITY);
        exchange(&mut socket, PING, PONG);
        exchange(
            &mut socket,
            &[request(&[b"QUIT"]), PING.to_vec()].concat(),
            OK,
        );
        closed(&mut socket);
        let mut socket = connect(ready(&mut server));
        exchange(&mut socket, b"*2\r\n$4\r\nAUTH\r\n$1048577\r\n", PROTOCOL);
        closed(&mut socket);
        stop(server);
    }
}

#[test]
fn ipv6_loopback_preserves_authentication_and_listener_identity_on_every_backend() {
    let password = PasswordFile::new();
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        for required in [false, true] {
            let db = policy.map(|_| Database::new());
            let mut service = server(
                required.then_some(&password),
                db.as_ref().zip(policy),
                "initialize",
                |cmd| {
                    cmd.env("FERRITE_BIND_ADDR", "[::1]:0");
                },
            );
            let address = ready(&mut service);
            assert_eq!(address.ip(), std::net::Ipv6Addr::LOCALHOST);
            assert_ne!(address.port(), 0);
            let mut socket = connect(address);
            if required {
                exchange(&mut socket, PING, NOAUTH);
                exchange(&mut socket, &auth(&SECRET), OK);
            }
            exchange(&mut socket, PING, PONG);
            exchange(&mut socket, &request(&[b"QUIT"]), OK);
            closed(&mut socket);
            exchange(
                &mut connect(address),
                PING,
                if required { NOAUTH } else { PONG },
            );
            stop(service);
        }
    }
}

fn snapshot(db: &Database) -> Vec<(std::ffi::OsString, u64, u64, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(&db.0)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let stat = entry.metadata().unwrap();
            (
                entry.file_name(),
                stat.dev(),
                stat.ino(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

#[test]
fn invalid_security_has_no_persistent_startup_effects() {
    let password = PasswordFile::new();
    for policy in ["always", "everysec", "never"] {
        let db = Database::new();
        for mode in ["initialize", "reopen"] {
            if mode == "reopen" {
                let mut service =
                    server(Some(&password), Some((&db, policy)), "initialize", |_| {});
                let mut socket = connect(ready(&mut service));
                exchange(
                    &mut socket,
                    &[auth(&SECRET), request(&[b"SET", b"k", b"v"])].concat(),
                    &[OK, OK].concat(),
                );
                stop(service);
                OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(db.0.join("data.meta.tmp"))
                    .unwrap()
                    .write_all(b"stale")
                    .unwrap();
            }
            let before = snapshot(&db);
            for value in [
                OsStr::new(""),
                OsStr::new("relative"),
                OsStr::new("/nonexistent/private-path-sentinel"),
            ] {
                rejected(server(None, Some((&db, policy)), mode, |cmd| {
                    cmd.env("FERRITE_PASSWORD_FILE", value);
                }));
                assert!(snapshot(&db) == before, "invalid path changed database");
            }
            for (name, value) in [
                ("FERRITE_PASSWORD", OsStr::new("")),
                ("FERRITE_PASSWORD", OsStr::from_bytes(b"\xff")),
                ("FERRITE_ALLOW_EXTERNAL", OsStr::new("")),
                ("FERRITE_ALLOW_EXTERNAL", OsStr::new("0")),
                ("FERRITE_ALLOW_EXTERNAL", OsStr::new("1")),
                ("FERRITE_ALLOW_EXTERNAL", OsStr::from_bytes(b"\xff")),
            ] {
                rejected(server(Some(&password), Some((&db, policy)), mode, |cmd| {
                    cmd.env(name, value);
                }));
                assert!(
                    snapshot(&db) == before,
                    "forbidden override changed database"
                );
            }
            fs::set_permissions(&password.path, fs::Permissions::from_mode(0o644)).unwrap();
            rejected(server(Some(&password), Some((&db, policy)), mode, |_| {}));
            fs::set_permissions(&password.path, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(snapshot(&db) == before, "unsafe file changed database");

            // Place the file path under the configured AOF directory; even a
            // missing entry must fail before recovery or initialization.
            rejected(server(None, Some((&db, policy)), mode, |cmd| {
                cmd.env("FERRITE_PASSWORD_FILE", db.0.join("password"));
            }));
            assert!(snapshot(&db) == before, "overlap changed database");
        }
    }
}

#[test]
fn invalid_exposure_preflight_on_every_backend_has_no_file_or_bind_effects() {
    let password = PasswordFile::new();
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        let db = policy.map(|_| Database::new());
        let backend = db.as_ref().zip(policy);
        for mode in ["initialize", "reopen"] {
            if mode == "reopen" {
                if backend.is_none() {
                    continue;
                }
                let mut service = server(Some(&password), backend, "initialize", |_| {});
                let mut socket = connect(ready(&mut service));
                exchange(
                    &mut socket,
                    &[auth(&SECRET), request(&[b"SET", b"k", b"v"])].concat(),
                    &[OK, OK].concat(),
                );
                stop(service);
            }
            let before = db.as_ref().map(snapshot);
            for (address, flag, credential) in [
                ("127.0.0.1:0", OsStr::new("1"), true),
                ("[::1]:0", OsStr::new("1"), true),
                ("10.0.0.1:0", OsStr::new("1"), true),
                ("[fc00::1]:0", OsStr::new("1"), true),
                ("[fc00::1%1]:6379", OsStr::new("1"), true),
                ("[::ffff:10.0.0.1]:6379", OsStr::new("1"), true),
                ("10.0.0.1:6379", OsStr::new("1"), false),
                ("10.0.0.1:6379", OsStr::from_bytes(b"\xff"), true),
            ] {
                rejected(server(
                    credential.then_some(&password),
                    backend,
                    mode,
                    |cmd| {
                        cmd.env("FERRITE_BIND_ADDR", address)
                            .env("FERRITE_ALLOW_EXTERNAL", flag);
                    },
                ));
                assert!(
                    db.as_ref().map(snapshot) == before,
                    "invalid exposure changed database"
                );
            }
        }
    }
}

#[test]
fn rotation_reopens_data_and_denied_mutations_never_append() {
    let password = PasswordFile::new();
    for policy in ["always", "everysec", "never"] {
        fs::write(&password.path, SECRET).unwrap();
        let db = Database::new();
        let mut service = server(Some(&password), Some((&db, policy)), "initialize", |cmd| {
            cmd.env("RUST_LOG", "trace");
        });
        let address = ready(&mut service);
        let mut authorized = connect(address);
        exchange(
            &mut authorized,
            &[auth(&SECRET), request(&[b"SET", b"k", b"v"])].concat(),
            &[OK, OK].concat(),
        );
        let before = fs::read(db.0.join("data.aof")).unwrap();
        let mut denied = connect(address);
        exchange(
            &mut denied,
            &[
                request(&[b"GET", b"k"]),
                auth(b"candidate-payload-sentinel"),
                request(&[b"SET", b"k", b"denied"]),
                request(&[b"DEL", b"k"]),
                request(&[b"EXPIRE", b"k", b"0"]),
                request(&[b"QUIT"]),
            ]
            .concat(),
            &[NOAUTH, WRONG, NOAUTH, NOAUTH, NOAUTH, OK].concat(),
        );
        closed(&mut denied);
        assert!(
            fs::read(db.0.join("data.aof")).unwrap() == before,
            "denied operation appended effect"
        );
        exchange(&mut authorized, &request(&[b"SET", b"k", b"next"]), OK);
        let after = fs::read(db.0.join("data.aof")).unwrap();
        let effect = decode_record(&after[before.len()..]).unwrap();
        assert_eq!(effect.header.sequence, 2);
        assert!(matches!(effect.effect, Effect::Set { .. }));
        assert!(!after.windows(SECRET.len()).any(|part| part == SECRET));
        stop(service);
        fs::write(&password.path, ROTATED).unwrap();
        for _ in 0..2 {
            let mut service = server(Some(&password), Some((&db, policy)), "reopen", |_| {});
            let mut socket = connect(ready(&mut service));
            assert_eq!(
                Metadata::decode(&fs::read(db.0.join("data.meta")).unwrap())
                    .unwrap()
                    .synchronized_sequence,
                2
            );
            exchange(
                &mut socket,
                &[auth(&SECRET), auth(&ROTATED), request(&[b"GET", b"k"])].concat(),
                &[WRONG, OK, b"$4\r\nnext\r\n"].concat(),
            );
            stop(service);
        }
    }
}

#[test]
fn valid_security_preserves_recovery_before_bind_and_bind_failure_reopen() {
    let password = PasswordFile::new();
    for policy in ["always", "everysec", "never"] {
        let db = Database::new();
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut blocked = server(Some(&password), Some((&db, policy)), "initialize", |cmd| {
            cmd.env(
                "FERRITE_BIND_ADDR",
                occupied.local_addr().unwrap().to_string(),
            );
        });
        assert_eq!(blocked.wait_for_exit().code(), Some(1));
        assert!(blocked.stderr.read().contains("I/O error"));
        assert!(!blocked.log.read().contains("TCP accept loop started"));
        check_redacted(&blocked);
        let mut recovered = server(Some(&password), Some((&db, policy)), "reopen", |_| {});
        let mut socket = connect(ready(&mut recovered));
        exchange(
            &mut socket,
            &[auth(&SECRET), request(&[b"SET", b"k", b"v"])].concat(),
            &[OK, OK].concat(),
        );
        stop(recovered);

        let aof = db.0.join("data.aof");
        let mut corrupt = fs::read(&aof).unwrap();
        *corrupt.last_mut().unwrap() ^= 1;
        fs::write(&aof, &corrupt).unwrap();
        let mut failed = server(Some(&password), Some((&db, policy)), "reopen", |_| {});
        assert_eq!(failed.wait_for_exit().code(), Some(1));
        assert!(failed.stderr.read().contains("persistence error"));
        assert!(!failed.log.read().contains("TCP listener bound"));
        check_redacted(&failed);
        assert!(fs::read(aof).unwrap() == corrupt);
    }
}

#[path = "../fixtures/metadata.rs"]
mod metadata_fixture;
use metadata_fixture::COMMAND_REPLY;

const INFO_SERVER: &[u8] = b"$34\r\n# Server\r\nserver_name:ferrite-kv\r\n\r\n";
const INFO_MEMORY: &[u8] =
    b"$66\r\n# Server\r\nserver_name:ferrite-kv\r\n\r\n# Persistence\r\naof_enabled:0\r\n\r\n";
const INFO_AOF: &[u8] =
    b"$66\r\n# Server\r\nserver_name:ferrite-kv\r\n\r\n# Persistence\r\naof_enabled:1\r\n\r\n";
const SAVE: &[u8] = b"*2\r\n$4\r\nsave\r\n$0\r\n\r\n";
const APPENDONLY_NO: &[u8] = b"*2\r\n$10\r\nappendonly\r\n$2\r\nno\r\n";
const APPENDONLY_YES: &[u8] = b"*2\r\n$10\r\nappendonly\r\n$3\r\nyes\r\n";

#[test]
fn metadata_golden_replies_and_rejections_in_every_mode_and_backend() {
    let password = PasswordFile::new();
    assert_eq!(COMMAND_REPLY.len(), 638);
    assert_eq!(INFO_AOF.len(), 73);
    assert_eq!(APPENDONLY_YES.len(), 30);
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        for required in [false, true] {
            let db = policy.map(|_| Database::new());
            let mut service = server(
                required.then_some(&password),
                db.as_ref().zip(policy),
                "initialize",
                |cmd| {
                    cmd.env("RUST_LOG", "trace");
                },
            );
            let address = ready(&mut service);
            let persistence: &[u8] = if policy.is_some() {
                b"$30\r\n# Persistence\r\naof_enabled:1\r\n\r\n"
            } else {
                b"$30\r\n# Persistence\r\naof_enabled:0\r\n\r\n"
            };
            let info = if policy.is_some() {
                INFO_AOF
            } else {
                INFO_MEMORY
            };
            let appendonly = if policy.is_some() {
                APPENDONLY_YES
            } else {
                APPENDONLY_NO
            };
            let success: &[(&[&[u8]], &[u8])] = &[
                (&[b"iNfO"], info),
                (&[b"INFO", b"sErVeR"], INFO_SERVER),
                (&[b"INFO", b"pErSiStEnCe"], persistence),
                (&[b"cOnFiG", b"gEt", b"SaVe"], SAVE),
                (&[b"CONFIG", b"GET", b"aPpEnDoNlY"], appendonly),
                (&[b"cOmMaNd"], COMMAND_REPLY),
            ];
            let unsupported = b"-ERR unsupported command\r\n".as_slice();
            let invalid: &[(&[&[u8]], &[u8])] = &[
                (&[b"INFO", b"all"], unsupported),
                (&[b"INFO", b"memory"], unsupported),
                (&[b"INFO", b""], unsupported),
                (
                    &[b"INFO", b"server", b"persistence"],
                    b"-ERR wrong number of arguments for INFO\r\n",
                ),
                (&[b"INFO", b"\0\xff\r\n"], unsupported),
                (&[b"INFO", b"candidate-payload-sentinel"], unsupported),
                (&[b"CONFIG"], unsupported),
                (
                    &[b"CONFIG", b"GET"],
                    b"-ERR wrong number of arguments for CONFIG\r\n",
                ),
                (
                    &[b"CONFIG", b"GET", b"save", b"appendonly"],
                    b"-ERR wrong number of arguments for CONFIG\r\n",
                ),
                (&[b"CONFIG", b"GET", b"*"], unsupported),
                (&[b"CONFIG", b"GET", b"append*"], unsupported),
                (&[b"CONFIG", b"GET", b"requirepass"], unsupported),
                (&[b"CONFIG", b"GET", b"dir"], unsupported),
                (&[b"CONFIG", b"GET", b"\0\xff"], unsupported),
                (&[b"CONFIG", b"GET", &SECRET], unsupported),
                (&[b"CONFIG", b"GET", b"private-path-sentinel"], unsupported),
                (&[b"CONFIG", b"SET", b"requirepass", &SECRET], unsupported),
                (&[b"CONFIG", b"SET", b"appendonly", b"yes"], unsupported),
                (&[b"CONFIG", b"REWRITE"], unsupported),
                (&[b"CONFIG", b"RESETSTAT"], unsupported),
                (&[b"CONFIG", b"HELP"], unsupported),
                (&[b"COMMAND", b"COUNT"], unsupported),
                (&[b"COMMAND", b"INFO", b"GET"], unsupported),
                (&[b"COMMAND", b"GETKEYS", b"GET", b"k"], unsupported),
                (&[b"COMMAND", b"DOCS"], unsupported),
                (&[b"COMMAND", b"HELP"], unsupported),
                (&[b"COMMAND\0"], unsupported),
            ];
            let mut socket = connect(address);
            if required {
                // Every form, including malformed proposals, has NOAUTH precedence.
                for chunk in success.iter().chain(invalid).collect::<Vec<_>>().chunks(7) {
                    let mut pending = connect(address);
                    for (args, _) in chunk {
                        exchange(&mut pending, &request(args), NOAUTH);
                    }
                    exchange(&mut pending, &auth(&SECRET), OK);
                }
                exchange(&mut socket, &auth(&SECRET), OK);
            }
            for (args, expected) in success.iter().chain(invalid) {
                exchange(
                    &mut socket,
                    &[request(args), PING.to_vec()].concat(),
                    &[*expected, PONG].concat(),
                );
            }
            // Rejected configuration requests do not change later responses.
            exchange(
                &mut socket,
                &request(&[b"CONFIG", b"GET", b"appendonly"]),
                appendonly,
            );
            // Metadata and ordinary commands share one ordered response path.
            exchange(
                &mut socket,
                &[
                    request(&[b"SET", b"k", b"\0\xff"]),
                    request(&[b"INFO"]),
                    request(&[b"GET", b"k"]),
                    request(&[b"COMMAND"]),
                ]
                .concat(),
                &[OK, info, b"$2\r\n\0\xff\r\n", COMMAND_REPLY].concat(),
            );
            if let Some(db) = &db {
                let bytes = fs::read(db.0.join("data.aof")).unwrap();
                let record =
                    decode_record(&bytes[ferrite_kv::persistence::PROLOGUE_BYTES..]).unwrap();
                assert_eq!(record.header.sequence, 1);
                assert!(
                    record.effect
                        == Effect::Set {
                            key: b"k",
                            value: b"\0\xff"
                        }
                );
                assert!(!bytes.windows(SECRET.len()).any(|part| part == SECRET));
            }
            stop(service);
        }
    }
}

#[test]
fn metadata_pending_budgets_and_protocol_limits_preserve_terminal_order() {
    each_backend(|address| {
        let metadata = request(&[b"COMMAND"]);
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[metadata.repeat(7), auth(&SECRET), metadata.clone()].concat(),
            &[NOAUTH.repeat(7), OK.to_vec(), COMMAND_REPLY.to_vec()].concat(),
        );
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[metadata.repeat(8), auth(&SECRET), metadata.clone()].concat(),
            &NOAUTH.repeat(8),
        );
        closed(&mut socket);
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[
                request(&[b"INFO", &[b'x'; 1024]]),
                auth(&SECRET),
                request(&[b"INFO", &[b'x'; 1025]]),
                PING.to_vec(),
            ]
            .concat(),
            &[NOAUTH, OK, b"-ERR unsupported command\r\n", PONG].concat(),
        );
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[
                b"*2\r\n$4\r\nINFO\r\n$1025\r\n".to_vec(),
                auth(&SECRET),
                metadata.clone(),
            ]
            .concat(),
            PROTOCOL,
        );
        closed(&mut socket);
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[
                auth(&SECRET),
                metadata.clone(),
                auth(b"wrong"),
                metadata.clone(),
            ]
            .concat(),
            &[OK, COMMAND_REPLY, WRONG].concat(),
        );
        closed(&mut socket);
        let mut socket = connect(address);
        exchange(
            &mut socket,
            &[
                auth(&SECRET),
                metadata.clone(),
                request(&[b"QUIT"]),
                metadata,
            ]
            .concat(),
            &[OK, COMMAND_REPLY, OK].concat(),
        );
        closed(&mut socket);
    });
}

#[test]
fn authenticated_memory_and_persistent_sampled_lru_ordered_pipelines() {
    let password = PasswordFile::new();
    for policy in [None, Some("always"), Some("everysec"), Some("never")] {
        let db = Database::new();
        let backend = policy.map(|policy| (&db, policy));
        let configure = |cmd: &mut Command| {
            cmd.env("FERRITE_SHARD_COUNT", "1")
                .env("FERRITE_MAX_MEMORY_BYTES", "259")
                .env("FERRITE_EVICTION_POLICY", "sampled-lru");
            if backend.is_some() {
                cmd.env("FERRITE_AOF_FORMAT", "2");
            }
        };
        let mut process = server(Some(&password), backend, "initialize", configure);
        let mut client = connect(ready(&mut process));
        let a = request(&[b"SET", b"a", b"x"]);
        let b = request(&[b"SET", b"b", b"\0\xff"]);
        let get_a = request(&[b"GET", b"a"]);
        let get_b = request(&[b"GET", b"b"]);
        expect_response(&mut client, &a, NOAUTH);
        expect_response(&mut client, &request(&[b"INFO"]), NOAUTH);
        let mut denied = connect(ready(&mut process));
        expect_response(&mut denied, &request(&[b"QUIT"]), OK);
        closed(&mut denied);
        expect_response(
            &mut client,
            &[auth(&SECRET), a, b, get_a.clone(), get_b.clone()].concat(),
            b"+OK\r\n+OK\r\n+OK\r\n$-1\r\n$2\r\n\0\xff\r\n",
        );
        expect_response(
            &mut client,
            &request(&[b"SET", b"c", b"oversized"]),
            b"-ERR storage memory limit exceeded\r\n",
        );
        process.send_signal("-TERM");
        assert_clean_shutdown(&mut process, "SIGTERM");
        if backend.is_some() {
            let original_aof = fs::read(db.0.join("data.aof")).unwrap();
            let original_meta = fs::read(db.0.join("data.meta")).unwrap();
            let error = rejected_startup(server(Some(&password), backend, "reopen", |cmd| {
                configure(cmd);
                cmd.env("FERRITE_EVICTION_POLICY", "noeviction")
                    .env_remove("FERRITE_AOF_FORMAT");
            }));
            assert!(error.contains("persistence error"));
            assert_eq!(fs::read(db.0.join("data.aof")).unwrap(), original_aof);
            assert_eq!(fs::read(db.0.join("data.meta")).unwrap(), original_meta);
            let mut process = server(Some(&password), backend, "reopen", |cmd| {
                configure(cmd);
                cmd.env("FERRITE_EVICTION_POLICY", "noeviction");
            });
            let mut client = connect(ready(&mut process));
            expect_response(
                &mut client,
                &[auth(&SECRET), get_a, get_b].concat(),
                b"+OK\r\n$-1\r\n$2\r\n\0\xff\r\n",
            );
            process.send_signal("-TERM");
            assert_clean_shutdown(&mut process, "SIGTERM");
        }
    }
}

#[test]
fn invalid_memory_startup_has_no_file_effects_and_security_errors_win() {
    let db = Database::new();
    for (memory, eviction, format) in [
        ("255", "noeviction", "1"),
        ("259", "sampled-lru", "1"),
        ("259", "invalid", "2"),
        ("259", "noeviction", "unknown"),
    ] {
        for invalid_security in [false, true] {
            let error =
                rejected_startup(server(None, Some((&db, "always")), "initialize", |cmd| {
                    cmd.env("FERRITE_MAX_MEMORY_BYTES", memory)
                        .env("FERRITE_EVICTION_POLICY", eviction)
                        .env("FERRITE_AOF_FORMAT", format);
                    if invalid_security {
                        cmd.env("FERRITE_PASSWORD", "invalid");
                    }
                }));
            if invalid_security {
                assert_eq!(error, SECURITY_ERROR);
            } else {
                assert!(error.contains("invalid memory or AOF format configuration"));
            }
            assert_eq!(fs::read_dir(&db.0).unwrap().count(), 0);
        }
    }
}

#[test]
fn parser_terminal_suffix_isolates_backends_and_preserves_committed_prefix() {
    use ferrite_kv::persistence::{Format, VersionedEffect, decode_record_versioned};
    let password = PasswordFile::new();
    let key = b"m7c\0\xff";
    let value = vec![0xfe; 1025];
    let mutation = request(&[b"SET", key, &value]);
    let forbidden = request(&[b"SET", key, b"forbidden"]);
    let get = request(&[b"GET", key]);
    let bulk = [b"$1025\r\n".as_slice(), &value, b"\r\n"].concat();
    let malformed = b"*1\r\n$1\r\nx\r!";
    let login = auth(&SECRET);
    for backend in [
        None,
        Some(("1", "always")),
        Some(("1", "everysec")),
        Some(("1", "never")),
        Some(("2", "always")),
        Some(("2", "everysec")),
        Some(("2", "never")),
    ] {
        let db = backend.map(|_| Database::new());
        let binding = db.as_ref().zip(backend.map(|(_, policy)| policy));
        let configure = |cmd: &mut Command| {
            if let Some((format, _)) = backend {
                cmd.env("FERRITE_AOF_FORMAT", format);
            }
        };
        let mut service = server(Some(&password), binding, "initialize", configure);
        let address = ready(&mut service);
        let journal = || {
            db.as_ref()
                .map(|db| fs::read(db.0.join("data.aof")).unwrap())
        };
        let before = journal();
        let mut observer = connect(address);
        exchange(&mut observer, &login, OK);
        for wire in [
            [forbidden.as_slice(), malformed, &login, &forbidden].concat(),
            [b"*1\r\n$1025\r\n".as_slice(), &login, &forbidden].concat(),
        ] {
            let mut attacker = connect(address);
            let expected = if wire.starts_with(&forbidden) {
                [NOAUTH, PROTOCOL].concat()
            } else {
                PROTOCOL.to_vec()
            };
            exchange(&mut attacker, &wire, &expected);
            closed(&mut attacker);
            exchange(&mut observer, &get, b"$-1\r\n");
            assert_eq!(journal(), before);
        }
        let mut writer = connect(address);
        exchange(
            &mut writer,
            &[
                login.as_slice(),
                &mutation,
                &request(&[b"GET"]),
                &get,
                malformed,
                &forbidden,
            ]
            .concat(),
            &[
                OK,
                OK,
                b"-ERR wrong number of arguments for GET\r\n",
                &bulk,
                PROTOCOL,
            ]
            .concat(),
        );
        closed(&mut writer);
        exchange(&mut observer, &get, &bulk);
        let committed = journal();
        if let (Some((format, _)), Some(before), Some(committed)) = (backend, &before, &committed) {
            assert!(committed.starts_with(before));
            let format = if format == "1" {
                Format::V1
            } else {
                Format::V2
            };
            let record = decode_record_versioned(format, &committed[before.len()..]).unwrap();
            assert_eq!(record.header.sequence, 1);
            assert_eq!(
                record.effect,
                VersionedEffect::Legacy(Effect::Set { key, value: &value })
            );
        }
        let mut incomplete = connect(address);
        exchange(&mut incomplete, &login, OK);
        incomplete
            .write_all(&forbidden[..forbidden.len() - 1])
            .unwrap();
        incomplete.shutdown(std::net::Shutdown::Write).unwrap();
        closed(&mut incomplete);
        exchange(
            &mut observer,
            &[get.as_slice(), PING].concat(),
            &[bulk.as_slice(), PONG].concat(),
        );
        assert_eq!(journal(), committed);
        // Successful login followed immediately by malformed framing closes
        // before the subsequent valid mutation could enter either backend.
        let mut fresh = connect(address);
        exchange(
            &mut fresh,
            &[login.as_slice(), malformed, &forbidden].concat(),
            &[OK, PROTOCOL].concat(),
        );
        closed(&mut fresh);
        exchange(&mut observer, &get, &bulk);
        assert_eq!(journal(), committed);
        stop(service);
        if binding.is_some() {
            let mut reopened = server(Some(&password), binding, "reopen", configure);
            let mut client = connect(ready(&mut reopened));
            exchange(
                &mut client,
                &[login.as_slice(), &get].concat(),
                &[OK, &bulk].concat(),
            );
            assert_eq!(journal(), committed);
            stop(reopened);
        }
    }
}

#[test]
fn m7g_invalid_sampled_lru_preflight_has_no_side_effects() {
    let password = PasswordFile::new();
    for backend in [
        None,
        Some(("1", "always")),
        Some(("1", "everysec")),
        Some(("1", "never")),
        Some(("2", "always")),
        Some(("2", "everysec")),
        Some(("2", "never")),
    ] {
        for required in [false, true] {
            let db = Database::new();
            let binding = backend.map(|(_, policy)| (&db, policy));
            let ceilings: &[Option<&str>] = if backend.is_some_and(|(format, _)| format == "1") {
                &[None, Some("520")]
            } else {
                &[None]
            };
            for ceiling in ceilings {
                let error = rejected_startup(server(
                    required.then_some(&password),
                    binding,
                    "initialize",
                    |cmd| {
                        cmd.current_dir(&db.0)
                            .env("FERRITE_EVICTION_POLICY", "sampled-lru");
                        if let Some((format, _)) = backend {
                            cmd.env("FERRITE_AOF_FORMAT", format);
                        }
                        if let Some(ceiling) = ceiling {
                            cmd.env("FERRITE_MAX_MEMORY_BYTES", ceiling);
                        }
                    },
                ));
                assert_eq!(
                    error,
                    "FerriteKV: configuration error: invalid memory or AOF format configuration\n"
                );
                if !snapshot(&db).is_empty() {
                    db.preserve();
                    panic!("invalid startup created files");
                }
                eprintln!(
                    "R17 invalid sampled-lru {backend:?} ceiling={ceiling:?} required={required} PASS"
                );
            }
            let path = db.0.clone();
            drop(db);
            assert!(!path.exists());
        }
    }
}

#[test]
fn m7g_reopen_configuration_rejections_preserve_pair_before_readiness() {
    let password = PasswordFile::new();
    for (actual, wrong) in [("1", "2"), ("2", "1")] {
        for policy in ["always", "everysec", "never"] {
            for required in [false, true] {
                let db = Database::new();
                let backend = Some((&db, policy));
                let credential = required.then_some(&password);
                let correct = |cmd: &mut Command| {
                    cmd.env("FERRITE_AOF_FORMAT", actual);
                };
                let mut service = server(credential, backend, "initialize", correct);
                let mut socket = connect(ready(&mut service));
                if required {
                    exchange(&mut socket, &auth(&SECRET), OK);
                }
                exchange(&mut socket, &request(&[b"SET", b"k\0", b"\xff"]), OK);
                drop(socket);
                stop(service);
                OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(db.0.join("data.meta.tmp"))
                    .unwrap()
                    .write_all(b"stale")
                    .unwrap();
                let before = snapshot(&db);
                for (format, eviction) in [(actual, true), (wrong, false)] {
                    let error = rejected_startup(server(credential, backend, "reopen", |cmd| {
                        cmd.env("FERRITE_AOF_FORMAT", format);
                        if eviction {
                            cmd.env("FERRITE_EVICTION_POLICY", "sampled-lru");
                        }
                    }));
                    if eviction {
                        assert_eq!(
                            error,
                            "FerriteKV: configuration error: invalid memory or AOF format configuration\n"
                        );
                    } else {
                        assert!(error.contains("persistence error"), "{error}");
                    }
                    if snapshot(&db) != before {
                        db.preserve();
                        panic!("invalid reopen changed file identity or contents");
                    }
                }
                let mut service = server(credential, backend, "reopen", correct);
                let mut socket = connect(ready(&mut service));
                if required {
                    exchange(&mut socket, &auth(&SECRET), OK);
                }
                exchange(&mut socket, &request(&[b"GET", b"k\0"]), b"$1\r\n\xff\r\n");
                drop(socket);
                stop(service);
                assert!(!db.0.join("data.meta.tmp").exists());
                let path = db.0.clone();
                drop(db);
                assert!(!path.exists());
                eprintln!(
                    "R17 invalid reopen actual={actual} wrong={wrong} policy={policy} required={required} PASS"
                );
            }
        }
    }
}
