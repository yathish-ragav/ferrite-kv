use super::*;
use ferrite_kv::persistence::Metadata;
use std::os::unix::fs::DirBuilderExt;

const SET: &[u8] = b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$4\r\n\0\xff\r\n\r\n";
const GET: &[u8] = b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\n";
const SIZE: &[u8] = b"*1\r\n$6\r\nDBSIZE\r\n";

#[derive(Clone)]
pub(super) struct Database(pub(super) PathBuf, std::sync::Arc<DatabaseFixture>);

struct DatabaseFixture {
    path: PathBuf,
    preserve: std::sync::atomic::AtomicBool,
}

impl Database {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::var_os("FERRITE_TEST_EXT4_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        assert!(root.is_absolute());
        let path = root.join(format!(
            "ferrite-runtime-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(
            path.clone(),
            std::sync::Arc::new(DatabaseFixture {
                path,
                preserve: std::sync::atomic::AtomicBool::new(false),
            }),
        )
    }

    pub(super) fn preserve(&self) {
        self.1.preserve.store(true, Ordering::SeqCst);
    }

    fn server(&self, mode: &str, policy: &str) -> TestServer {
        self.bind("127.0.0.1:0", mode, policy)
    }

    fn bind(&self, address: &str, mode: &str, policy: &str) -> TestServer {
        TestServer::configured(address, None, |cmd| {
            cmd.env("FERRITE_AOF_DIR", &self.0)
                .env("FERRITE_AOF_MODE", mode)
                .env("FERRITE_AOF_POLICY", policy);
        })
        .with_database(self)
    }

    fn synced(&self) -> u64 {
        Metadata::decode(&fs::read(self.0.join("data.meta")).unwrap())
            .unwrap()
            .synchronized_sequence
    }
}

impl Drop for DatabaseFixture {
    fn drop(&mut self) {
        if self.preserve.load(Ordering::SeqCst) {
            eprintln!("preserved database fixture {}", self.path.display());
        } else if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!(
                "database fixture cleanup failed {}: {error}",
                self.path.display()
            );
            assert!(
                thread::panicking(),
                "database fixture cleanup failed: {error}"
            );
        }
    }
}

#[test]
fn invalid_settings_missing_pair_and_corrupt_replay_never_bind() {
    let db = Database::new();
    let partial = TestServer::configured("127.0.0.1:0", None, |cmd| {
        cmd.env("FERRITE_AOF_DIR", &db.0);
    })
    .with_database(&db);
    for server in [partial, db.server("initialize", "sensitive-value")] {
        let error = rejected_startup(server);
        assert!(error.contains("configuration error"));
        assert!(!error.contains("sensitive-value"));
        assert!(!error.contains(db.0.to_str().unwrap()));
    }
    assert!(fs::read_dir(&db.0).unwrap().next().is_none());
    assert!(rejected_startup(db.server("reopen", "always")).contains("persistence error"));
    let mut server = db.server("initialize", "always");
    expect_response(&mut connect(server.ready_address()), SET, b"+OK\r\n");
    assert!(rejected_startup(db.server("reopen", "never")).contains("Busy"));
    server.send_signal("-TERM");
    assert_clean_shutdown(&mut server, "SIGTERM");
    let aof = db.0.join("data.aof");
    let mut bytes = fs::read(&aof).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&aof, &bytes).unwrap();
    for mode in ["initialize", "reopen"] {
        let error = rejected_startup(db.server(mode, "everysec"));
        assert!(error.contains("persistence error"));
        assert!(!error.contains(db.0.to_str().unwrap()));
        if mode == "reopen" {
            assert!(error.contains("after sequence 0 at offset 24"), "{error}");
            assert!(!error.contains("checksum:"));
            assert!(!error.contains("time:"));
        }
        assert_eq!(fs::read(&aof).unwrap(), bytes);
    }
}

#[test]
fn policy_pipelines_signals_and_recovery() {
    let exists = b"*3\r\n$6\r\nEXISTS\r\n$1\r\nk\r\n$1\r\nk\r\n";
    let ttl = b"*2\r\n$3\r\nTTL\r\n$1\r\nk\r\n";
    let expire = b"*3\r\n$6\r\nEXPIRE\r\n$1\r\nk\r\n$4\r\n3600\r\n";
    let del = b"*3\r\n$3\r\nDEL\r\n$1\r\nk\r\n$1\r\nk\r\n";
    let overflow = b"*3\r\n$6\r\nEXPIRE\r\n$1\r\nk\r\n$19\r\n9223372036854775807\r\n";
    for policy in ["always", "everysec", "never"] {
        let db = Database::new();
        let mut server = db.server("initialize", policy);
        let addr = server.ready_address();
        let mut stream = connect(addr);
        expect_response(
            &mut stream,
            &[SET, GET, exists, ttl, overflow, SIZE, expire, ECHO, PING].concat(),
            &[
                b"+OK\r\n".as_slice(),
                ECHO_RESPONSE,
                b":2\r\n:-1\r\n-ERR value is not an integer or out of range\r\n:1\r\n:1\r\n",
                ECHO_RESPONSE,
                PONG,
            ]
            .concat(),
        );
        if policy == "always" {
            assert_eq!(db.synced(), 2);
        }
        server.send_signal("-TERM");
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        assert_clean_shutdown(&mut server, "SIGTERM");
        assert_eq!(db.synced(), if policy == "never" { 0 } else { 2 });
        let mut server = db.server("reopen", policy);
        let mut stream = connect(server.ready_address());
        assert_eq!(db.synced(), 2);
        expect_response(&mut stream, GET, ECHO_RESPONSE);
        stream.write_all(ttl).unwrap();
        let mut reply = String::new();
        io::BufRead::read_line(&mut io::BufReader::new(&stream).take(32), &mut reply).unwrap();
        assert!(
            (1..=3600).contains(
                &reply
                    .trim()
                    .strip_prefix(':')
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            )
        );
        expect_response(
            &mut stream,
            &[del.as_slice(), ttl, GET, SIZE].concat(),
            b":1\r\n:-2\r\n$-1\r\n:0\r\n",
        );
        server.send_signal("-INT");
        assert_clean_shutdown(&mut server, "SIGINT");
        assert_eq!(db.synced(), if policy == "never" { 2 } else { 3 });
    }
}

#[test]
fn everysec_synchronizes_idle_dirty_owner_after_disconnect() {
    let db = Database::new();
    let mut server = db.server("initialize", "everysec");
    expect_response(&mut connect(server.ready_address()), SET, b"+OK\r\n");
    let deadline = Instant::now() + WAIT;
    while db.synced() == 0 {
        assert!(Instant::now() < deadline, "idle barrier overdue");
        thread::sleep(POLL_INTERVAL);
    }
    assert_eq!(db.synced(), 1);
    server.send_signal("-TERM");
    assert_clean_shutdown(&mut server, "SIGTERM");
}

#[test]
fn concurrent_clients_share_one_order_and_recover_after_bind_failure() {
    let db = Database::new();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let failed = db.bind(
        &occupied.local_addr().unwrap().to_string(),
        "initialize",
        "always",
    );
    assert!(rejected_startup(failed).contains("I/O error"));
    let mut server = db.server("reopen", "everysec");
    let address = server.ready_address();
    thread::scope(|scope| {
        for i in 0..8 {
            scope.spawn(move || {
                let mut stream = connect(address);
                let pipeline = format!(
                    "*3\r\n$3\r\nSET\r\n$1\r\n{i}\r\n$1\r\n{i}\r\n*2\r\n$3\r\nGET\r\n$1\r\n{i}\r\n"
                );
                expect_response(
                    &mut stream,
                    pipeline.as_bytes(),
                    format!("+OK\r\n$1\r\n{i}\r\n").as_bytes(),
                );
            });
        }
    });
    expect_response(&mut connect(address), SIZE, b":8\r\n");
    server.send_signal("-INT");
    assert_clean_shutdown(&mut server, "SIGINT");
    assert_eq!(db.synced(), 8);
    let mut reopened = db.server("reopen", "never");
    expect_response(&mut connect(reopened.ready_address()), SIZE, b":8\r\n");
    reopened.send_signal("-TERM");
    assert_clean_shutdown(&mut reopened, "SIGTERM");
}

#[test]
fn fatal_file_change_closes_live_connections_and_exits_nonzero() {
    let db = Database::new();
    let mut server = db.server("initialize", "always");
    let addr = server.ready_address();
    let mut reader = connect(addr);
    let mut writer = connect(addr);
    expect_response(&mut reader, PING, PONG);
    expect_response(&mut writer, SET, b"+OK\r\n");
    fs::rename(db.0.join("owner.lock"), db.0.join("lost.lock")).unwrap();
    // The next maintenance turn must detect lock loss with both clients idle.
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    assert_eq!(writer.read(&mut [0]).unwrap(), 0);
    assert_eq!(server.wait_for_exit().code(), Some(1));
    assert!(server.stderr.read().contains("persistence error"));
    assert!(!server.log.read().contains("shutdown complete"));
    assert!(TcpStream::connect_timeout(&addr, WAIT).is_err());
}

#[test]
fn default_server_restarts_empty_without_creating_files() {
    let working = Database::new();
    for run in 0..2 {
        let mut server = TestServer::configured("127.0.0.1:0", None, |cmd| {
            cmd.current_dir(&working.0);
        });
        let mut client = connect(server.ready_address());
        expect_response(&mut client, &[GET, SIZE].concat(), b"$-1\r\n:0\r\n");
        if run == 0 {
            expect_response(
                &mut client,
                &[SET, GET].concat(),
                &[b"+OK\r\n".as_slice(), ECHO_RESPONSE].concat(),
            );
        }
        server.send_signal("-TERM");
        assert_clean_shutdown(&mut server, "SIGTERM");
        assert!(fs::read_dir(&working.0).unwrap().next().is_none());
    }
}

#[test]
fn acknowledged_suffix_loss_and_damage_on_offline_copies() {
    use ferrite_kv::persistence::{
        Effect, HEADER_BYTES, PROLOGUE_BYTES, RecordHeader, decode_record, validate_replay,
    };
    use std::{collections::BTreeMap, os::unix::process::ExitStatusExt};

    let source = Database::new();
    let mut server = source.server("initialize", "always");
    let expire = b"*3\r\n$6\r\nEXPIRE\r\n$1\r\nk\r\n$4\r\n3600\r\n";
    expect_response(
        &mut connect(server.ready_address()),
        &[SET, expire].concat(),
        b"+OK\r\n:1\r\n",
    );
    server.send_signal("-TERM");
    assert_clean_shutdown(&mut server, "SIGTERM");
    let prefix = fs::read(source.0.join("data.aof")).unwrap();

    let mut server = source.server("reopen", "never");
    let mut stream = connect(server.ready_address());
    let put = b"*3\r\n$3\r\nSET\r\n$1\r\nb\r\n$1\r\nv\r\n";
    let del = b"*4\r\n$3\r\nDEL\r\n$1\r\nk\r\n$1\r\nz\r\n$1\r\nk\r\n";
    expect_response(
        &mut stream,
        &[put.as_slice(), del, GET, SIZE].concat(),
        b"+OK\r\n:1\r\n$-1\r\n:1\r\n",
    );
    server.send_signal("-KILL");
    assert_eq!(server.wait_for_exit().signal(), Some(nix::libc::SIGKILL));

    let log = fs::read(source.0.join("data.aof")).unwrap();
    let metadata = fs::read(source.0.join("data.meta")).unwrap();
    let marker = Metadata::decode(&metadata).unwrap();
    assert_eq!(marker.synchronized_sequence, 2);
    assert_eq!(marker.synchronized_end as usize, prefix.len());
    assert!(log.starts_with(&prefix));

    // Fold the requested effects, independently of the records returned
    // by the decoder. Recompute all charges from the surviving rows.
    let mut rows = BTreeMap::new();
    let mut offset = PROLOGUE_BYTES;
    let mut ends = vec![];
    for index in 1..=4 {
        let header = RecordHeader::decode(&log[offset..offset + HEADER_BYTES]).unwrap();
        let end = offset + header.record_len().unwrap();
        let record = decode_record(&log[offset..end]).unwrap();
        assert_eq!(record.header.sequence, index);
        let k = b"k".as_slice();
        let expected = match index {
            1 => Effect::Set {
                key: k,
                value: b"\0\xff\r\n",
            },
            2 => Effect::PexpireAt {
                key: k,
                deadline: i64::try_from(header.time).unwrap() + 3_600_000,
            },
            3 => Effect::Set {
                key: b"b",
                value: b"v",
            },
            4 => Effect::Del(vec![k]),
            _ => unreachable!(),
        };
        assert_eq!(record.effect, expected);
        match expected {
            Effect::Set { key, value } => {
                rows.insert(key, (value, None));
            }
            Effect::PexpireAt { key, deadline } => rows.get_mut(key).unwrap().1 = Some(deadline),
            Effect::Del(keys) => {
                for key in keys {
                    rows.remove(key).unwrap();
                }
            }
        }
        offset = end;
        if index < 2 {
            continue;
        }
        ends.push(end);
        let copy = source.offline_copy(&log[..end]);
        let report = validate_replay(
            &log[..end],
            end as u64,
            &metadata,
            Default::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(report.prefix.sequence, index);
        assert_eq!(report.residents, rows.len());
        assert_eq!(
            report.payload_bytes,
            rows.iter()
                .map(|(k, (v, _))| k.len() + v.len())
                .sum::<usize>()
        );
        assert_eq!(
            report.volatile,
            rows.values().filter(|(_, d)| d.is_some()).count()
        );
        for _ in 0..2 {
            let mut reopened = copy.server("reopen", "always");
            let mut client = connect(reopened.ready_address());
            assert_eq!(copy.synced(), index);
            for (key, get) in [
                (k, GET),
                (
                    b"b".as_slice(),
                    b"*2\r\n$3\r\nGET\r\n$1\r\nb\r\n".as_slice(),
                ),
            ] {
                let reply = match rows.get(key) {
                    None => b"$-1\r\n".to_vec(),
                    Some((value, _)) => {
                        [format!("${}\r\n", value.len()).as_bytes(), *value, b"\r\n"].concat()
                    }
                };
                expect_response(&mut client, get, &reply);
            }
            expect_response(&mut client, SIZE, format!(":{}\r\n", rows.len()).as_bytes());
            reopened.send_signal("-TERM");
            assert_clean_shutdown(&mut reopened, "SIGTERM");
            assert_eq!(fs::read(copy.0.join("data.aof")).unwrap(), &log[..end]);
        }
        eprintln!(
            "modeled surviving sequence={index} residents={} payload={} volatile={}",
            report.residents, report.payload_bytes, report.volatile
        );
    }
    assert_eq!(ends[0], prefix.len());
    assert_eq!(offset, log.len());

    // Covered shortfall, incomplete suffix and complete interior/final damage.
    let corrupt = |end: usize| {
        let mut damaged = log.clone();
        damaged[end - 1] ^= 1;
        damaged
    };
    for damaged in [
        log[..ends[0] - 1].to_vec(),
        log[..ends[2] - 1].to_vec(),
        corrupt(ends[1]),
        corrupt(ends[2]),
    ] {
        let copy = source.offline_copy(&damaged);
        for policy in ["never", "always"] {
            assert!(rejected_startup(copy.server("reopen", policy)).contains("AOF replay failed"));
            assert_eq!(fs::read(copy.0.join("data.aof")).unwrap(), damaged);
            assert_eq!(fs::read(copy.0.join("data.meta")).unwrap(), metadata);
        }
    }
    assert_eq!(fs::read(source.0.join("data.aof")).unwrap(), log);
    assert_eq!(fs::read(source.0.join("data.meta")).unwrap(), metadata);
}

impl Database {
    fn offline_copy(&self, bytes: &[u8]) -> Self {
        let copy = Self::new();
        for name in ["owner.lock", "data.meta", "data.aof"] {
            fs::copy(self.0.join(name), copy.0.join(name)).unwrap();
        }
        fs::write(copy.0.join("data.aof"), bytes).unwrap();
        copy
    }
}
