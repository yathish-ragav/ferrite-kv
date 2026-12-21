//! SIGKILL leaves the host page cache intact. Only the test binary has
//! checkpoints. The parent drives the real listener and owns all fixtures.
use super::process::{self, Process, WAIT};
use super::*;
use crate::config::{PersistenceConfig, ServerConfig};
use std::{
    net::{SocketAddr, TcpStream},
    os::unix::process::ExitStatusExt,
    sync::OnceLock,
};

const CHILD: &str = "FERRITE_TEST_CRASH_POINT";
const SET: &[u8] = b"*3\r\n$3\r\nSET\r\n$1\r\nb\r\n$2\r\n\0\xff\r\n";
static TARGET: OnceLock<String> = OnceLock::new();

pub(super) fn pause() -> ! {
    let fail_safe = Instant::now() + WAIT + WAIT;
    process::announce(&format!("checkpoint-{}", TARGET.get().unwrap()), "reached");
    process::seal_child();
    process::await_permit_until(fail_safe);
    panic!("parent did not terminate child");
}

pub(super) fn checkpoint(stage: Stage) {
    let Some(target) = TARGET.get() else { return };
    eprintln!(
        "crash child pid={} target={target} owner_stage={stage:?}",
        std::process::id()
    );
    let target = target.strip_prefix("v2-").unwrap_or(target);
    // Exclude the recovery barrier and idle maintenance releases.
    if !target.starts_with("floor-")
        && !EVENTS.with_borrow(|events| events.contains(&Stage::Append))
    {
        return;
    }
    if stage == Stage::Append {
        // Prevent a scheduled everysec barrier from racing the parent's
        // observation of an acknowledged dirty suffix.
        NOW.set(Some(Instant::now()));
        if target == "partial" {
            WRITES.with_borrow_mut(|w| w.extend([Action::Short(37), Action::Pause]));
        }
    }
    if target.strip_prefix("floor-").unwrap_or(target) == format!("{stage:?}") {
        pause();
    }
}

pub(super) fn listener_ready(address: SocketAddr) {
    if TARGET.get().is_some() {
        process::announce("ready", &address.to_string());
    }
}

fn launch(tmp: &Temp, target: &str, policy: &str) -> Process {
    launch_with(tmp, target, policy, |_| {})
}

fn launch_with(
    tmp: &Temp,
    target: &str,
    policy: &str,
    configure: impl FnOnce(&mut std::process::Command),
) -> Process {
    Process::launch(tmp, &format!("{policy}-{target}"), |command| {
        command
            .env(CHILD, target)
            .env("FERRITE_TEST_DATABASE", &tmp.0)
            .env("FERRITE_TEST_POLICY", policy);
        configure(command);
    })
}

fn serve(target: String) {
    let composite = target.starts_with("v2-");
    process::connect_child();
    TARGET.set(target).unwrap();
    tracing_subscriber::fmt().with_ansi(false).init();
    let config = ServerConfig {
        storage_shards: if composite {
            ShardCount::new(1).unwrap()
        } else {
            ShardCount::default()
        },
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        storage_limits: StorageLimits {
            max_entries: 2,
            max_payload_bytes: 5,
        },
        ..Default::default()
    };
    let mut settings = PersistenceConfig::from_overrides(
        Some("reopen".as_ref()),
        std::env::var_os("FERRITE_TEST_DATABASE").as_deref(),
        std::env::var_os("FERRITE_TEST_POLICY").as_deref(),
    )
    .unwrap()
    .unwrap();
    if composite {
        crate::config::configure_memory(
            Some("259".as_ref()),
            Some("sampled-lru".as_ref()),
            Some("2".as_ref()),
            Some(&mut settings),
        )
        .unwrap();
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(crate::server::persistent::run(
            config,
            settings,
            std::future::pending(),
        ))
        .unwrap();
    panic!("server exited before SIGKILL");
}

fn interrupt_tcp_request(tmp: &Temp, target: &str, policy: &str) {
    interrupt_child(launch(tmp, target, policy), target, |_| {});
}

fn interrupt_child(mut child: Process, target: &str, after_ready: impl FnOnce(&Process)) {
    let address: SocketAddr = child.expect("ready").unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    assert_ne!(address.port(), 0);
    after_ready(&child);
    child.phase("connect");
    let mut client = TcpStream::connect_timeout(&address, WAIT).unwrap();

    // A rejected SET cannot consume the next sequence or trip the hook.
    let rejected_set: &[u8] = if target.starts_with("v2-") {
        b"*3\r\n$3\r\nSET\r\n$1\r\nb\r\n$5\r\nlarge\r\n"
    } else {
        b"*3\r\n$3\r\nSET\r\n$1\r\nb\r\n$3\r\nbig\r\n"
    };
    child.phase("rejected request/reply");
    write_request(&mut client, rejected_set);
    let rejected = b"-ERR storage payload limit exceeded\r\n";
    let mut response = [0; 64];
    read_reply(&mut client, &mut response[..rejected.len()]);
    assert_eq!(&response[..rejected.len()], rejected);
    child.phase("candidate write");
    write_request(&mut client, SET);
    if target.strip_prefix("v2-").unwrap_or(target) == "delivered" {
        child.phase("delivered reply");
        read_reply(&mut client, &mut response[..5]);
        assert_eq!(&response[..5], b"+OK\r\n");
    } else {
        assert_eq!(
            child
                .expect_terminal(&format!("checkpoint-{target}"))
                .unwrap(),
            "reached"
        );
    }
    assert_eq!(
        child.finish(true).unwrap().signal(),
        Some(nix::libc::SIGKILL)
    );
    client.set_read_timeout(Some(WAIT)).unwrap();
    assert_eq!(client.read(&mut response).unwrap(), 0);
}

#[test]
fn tcp_crash_boundaries_replay_only_complete_mutations() {
    if let Ok(target) = std::env::var(CHILD) {
        return serve(target);
    }
    for (policy, target) in [
        ("always", "Append"),
        ("always", "partial"),
        ("always", "Apply"),
        ("always", "Applied"),
        ("always", "AofSync"),
        ("always", "Release"),
        ("always", "delivered"),
        ("everysec", "Release"),
        ("everysec", "delivered"),
        ("never", "Release"),
        ("never", "delivered"),
    ] {
        let tmp = Temp::new();
        let mut db = tmp.open(Initialize, Always).unwrap();
        db.set(b"a", b"x").unwrap();
        let previous = db.status().unwrap().0;
        db.close().unwrap();
        let prefix = tmp.log();
        interrupt_tcp_request(&tmp, target, policy);
        let meta = tmp.metadata();
        let covered = policy == "always" && matches!(target, "Release" | "delivered");
        assert_eq!(meta.synchronized_sequence, 1 + u64::from(covered));
        let record = encode_record(
            2,
            meta.floor,
            previous.checksum,
            &Effect::Set {
                key: b"b",
                value: b"\0\xff",
            },
        )
        .unwrap();
        let count = match target {
            "Append" => 0,
            "partial" => 37,
            _ => record.len(),
        };
        let survived = [prefix.as_slice(), &record[..count]].concat();
        assert_eq!(tmp.log(), survived);
        assert_eq!(
            meta.synchronized_end as usize,
            if covered {
                survived.len()
            } else {
                prefix.len()
            }
        );
        eprintln!(
            "SIGKILL {policy} {target} candidate_bytes={count} synchronized={}",
            meta.synchronized_sequence
        );
        if target == "delivered" {
            // Model loss separately, without editing the crash image. Only
            // the two dirty policies can reopen at the earlier boundary.
            let copy = Temp::new();
            for name in ["owner.lock", files::META, files::AOF] {
                fs::copy(tmp.0.join(name), copy.0.join(name)).unwrap();
            }
            fs::write(copy.0.join(files::AOF), &prefix).unwrap();
            if covered {
                assert!(matches!(copy.open(Reopen, Never), Err(Error::Replay(_))));
            } else {
                let mut db = copy.open(Reopen, Never).unwrap();
                assert_eq!(db.status().unwrap().0, previous);
                assert_eq!(db.get(b"b"), Ok(None));
                assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
                assert_eq!(db.store.totals(), (1, 2, 0));
                db.close().unwrap();
            }
            assert_eq!(copy.log(), prefix);
            assert_eq!(tmp.log(), survived);
        }
        if target == "partial" {
            assert!(matches!(
                tmp.open(Reopen, Never),
                Err(Error::Replay(ReplayError {
                    kind: ReplayFailure::IncompleteTail,
                    ..
                }))
            ));
            assert_eq!(tmp.log(), survived);
            let backup = Temp::new();
            let review = RepairReview::inspect(
                &tmp.0,
                &backup.0,
                Default::default(),
                Default::default(),
                Some(&record),
            )
            .unwrap();
            let approval = review.evidence();
            assert_eq!(approval.tail_bytes, 37);
            assert_eq!(approval.prefix.end_offset as usize, prefix.len());
            review.authorize_truncation(approval).unwrap();
            assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), survived);
            assert_eq!(
                fs::read(backup.0.join("original.meta")).unwrap(),
                meta.encode().unwrap()
            );
            assert_eq!(tmp.log(), prefix);
        }
        let complete = count == record.len();
        for _ in 0..2 {
            let mut db = tmp.open(Reopen, Never).unwrap();
            assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
            assert_eq!(
                db.get(b"b").unwrap().as_deref(),
                complete.then_some(&b"\0\xff"[..])
            );
            let n = usize::from(complete);
            assert_eq!(db.store.totals(), (1 + n, 2 + 3 * n, 0));
            assert_eq!(db.dbsize(), Ok(1 + n));
            assert_eq!(tmp.metadata().synchronized_sequence, 1 + n as u64);
            db.close().unwrap();
        }
    }
}

#[test]
fn read_only_floor_crash_then_rollback_uses_only_installed_metadata() {
    let clock = Arc::new(Manual::default());
    if let Ok(target) = std::env::var(CHILD) {
        process::connect_child();
        let path = PathBuf::from(std::env::var_os("FERRITE_TEST_DATABASE").unwrap());
        let mut db = FileOwner::open_with_clock(
            &path,
            Reopen,
            Never,
            Default::default(),
            Default::default(),
            clock.clone(),
        )
        .unwrap();
        TARGET.set(target).unwrap();
        clock.set(3001);
        db.get(b"a").unwrap();
        panic!("miss escaped the checkpoint");
    }
    for (point, published) in [
        ("floor-MetadataWrite", false),
        ("floor-MetadataSync", false),
        ("floor-Replace", false),
        ("floor-DirectorySync", true),
        ("floor-Release", true),
    ] {
        let tmp = Temp::new();
        clock.set(1000);
        let mut db = tmp.timed(Initialize, Always, &clock).unwrap();
        db.set(b"a", b"x").unwrap();
        assert_eq!(db.expire(b"a", 2), Ok(true));
        db.close().unwrap();
        let original = tmp.log();
        let previous = tmp.metadata();
        let mut child = launch(&tmp, point, "never");
        assert_eq!(
            child
                .expect_terminal(&format!("checkpoint-{point}"))
                .unwrap(),
            "reached"
        );
        assert_eq!(
            child.finish(true).unwrap().signal(),
            Some(nix::libc::SIGKILL)
        );
        let floor = if published { 3001 } else { 1000 };
        assert_eq!(tmp.metadata(), Metadata { floor, ..previous });
        assert_eq!(tmp.0.join("data.meta.tmp").exists(), !published);
        clock.set(1);
        for _ in 0..2 {
            let mut db = tmp.timed(Reopen, Never, &clock).unwrap();
            assert_eq!(
                db.ttl(b"a"),
                Ok(if published {
                    Ttl::Missing
                } else {
                    Ttl::RemainingMillis(2000)
                })
            );
            assert_eq!(
                db.store.totals(),
                if published { (0, 0, 0) } else { (1, 2, 1) }
            );
            assert_eq!(db.get(b"a").unwrap().is_none(), published);
            db.close().unwrap();
            assert!(!tmp.0.join("data.meta.tmp").exists());
            assert_eq!(tmp.log(), original);
            assert_eq!(tmp.metadata().floor, floor);
        }
        eprintln!("SIGKILL {point} recovered_floor={floor}");
    }
}

#[test]
fn composite_tcp_crash_checkpoints_and_independent_suffix_loss() {
    use crate::persistence::{VersionedEffect, encode_record_versioned};
    if let Ok(target) = std::env::var(CHILD) {
        return serve(target);
    }
    let options = super::memory::options(Format::V2, true);
    for (policy, target) in [
        ("always", "Append"),
        ("always", "partial"),
        ("always", "Apply"),
        ("always", "PartialApply"),
        ("always", "Applied"),
        ("always", "AofSync"),
        ("always", "Release"),
        ("always", "delivered"),
        ("everysec", "Release"),
        ("everysec", "delivered"),
        ("never", "Release"),
        ("never", "delivered"),
    ] {
        let tmp = Temp::new();
        let mut db = FileOwner::open_versioned(&tmp.0, Initialize, Always, options).unwrap();
        db.set(b"a", b"x").unwrap();
        let previous = db.status().unwrap().0;
        db.close().unwrap();
        let prefix = tmp.log();
        interrupt_tcp_request(&tmp, &format!("v2-{target}"), policy);
        let meta =
            Metadata::decode_versioned(Format::V2, &fs::read(tmp.0.join(files::META)).unwrap())
                .unwrap();
        let covered = policy == "always" && matches!(target, "Release" | "delivered");
        assert_eq!(meta.synchronized_sequence, 1 + u64::from(covered));
        let candidate = encode_record_versioned(
            Format::V2,
            2,
            meta.floor,
            previous.checksum,
            &VersionedEffect::EvictSet {
                victims: vec![b"a"],
                key: b"b",
                value: b"\0\xff",
            },
        )
        .unwrap();
        let count = match target {
            "Append" => 0,
            "partial" => 37,
            _ => candidate.len(),
        };
        let survived = [prefix.as_slice(), &candidate[..count]].concat();
        assert_eq!(tmp.log(), survived, "{policy} {target}");
        if target == "delivered" {
            let copy = Temp::new();
            for name in ["owner.lock", files::META, files::AOF] {
                fs::copy(tmp.0.join(name), copy.0.join(name)).unwrap();
            }
            fs::write(copy.0.join(files::AOF), &prefix).unwrap();
            let result = FileOwner::open_versioned(&copy.0, Reopen, Never, options);
            if covered {
                assert!(result.is_err());
            } else {
                let mut db = result.unwrap();
                assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
                assert_eq!(db.get(b"b"), Ok(None));
                db.close().unwrap();
            }
        }
        if target == "partial" {
            assert!(FileOwner::open_versioned(&tmp.0, Reopen, Never, options).is_err());
            assert_eq!(tmp.log(), survived);
            let backup = Temp::new();
            let review =
                RepairReview::inspect_versioned(&tmp.0, &backup.0, options, Some(&candidate))
                    .unwrap();
            let approved = review.evidence();
            review.authorize_truncation(approved).unwrap();
            assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), survived);
            assert_eq!(tmp.log(), prefix);
        }
        let complete = count == candidate.len();
        let mut db = FileOwner::open_versioned(&tmp.0, Reopen, Never, options).unwrap();
        assert_eq!(db.get(b"a").unwrap().is_some(), !complete);
        assert_eq!(
            db.get(b"b").unwrap().as_deref(),
            complete.then_some(&b"\0\xff"[..])
        );
        assert_eq!(db.dbsize(), Ok(1));
        db.close().unwrap();
    }
}

fn write_request(client: &mut TcpStream, mut request: &[u8]) {
    let deadline = Instant::now() + WAIT;
    while !request.is_empty() {
        client
            .set_write_timeout(Some(process::remaining(deadline).unwrap()))
            .unwrap();
        let count = client.write(request).unwrap();
        assert_ne!(count, 0);
        request = &request[count..];
    }
}

fn read_reply(client: &mut TcpStream, mut reply: &mut [u8]) {
    let deadline = Instant::now() + WAIT;
    while !reply.is_empty() {
        client
            .set_read_timeout(Some(process::remaining(deadline).unwrap()))
            .unwrap();
        let count = client.read(reply).unwrap();
        assert_ne!(count, 0, "premature TCP EOF");
        reply = &mut reply[count..];
    }
}

#[test]
fn inherited_lock_overlap_with_crash_child() {
    if let Ok(target) = std::env::var(CHILD) {
        return serve(target);
    }
    for (format, target) in [(Format::V1, "Append"), (Format::V2, "v2-Append")] {
        let tmp = Temp::new();
        let owner_tmp = Temp::new();
        let options = super::memory::options(format, format == Format::V2);
        let mut crash_db = FileOwner::open_versioned(&tmp.0, Initialize, Always, options).unwrap();
        crash_db.set(b"a", b"x").unwrap();
        crash_db.close().unwrap();
        let prefix = tmp.log();
        let meta = Metadata::decode_versioned(format, &fs::read(tmp.0.join(files::META)).unwrap())
            .unwrap();
        let owner = FileOwner::open_versioned(&owner_tmp.0, Initialize, Always, options).unwrap();
        let retained = owner.journal.dir.clone_lock();
        let lock = retained.metadata().unwrap();
        let child = launch_with(&tmp, target, "always", |command| {
            command.stdin(retained);
        });
        interrupt_child(child, target, |child| {
            let actual = fs::metadata(format!("/proc/{}/fd/0", child.pid())).unwrap();
            assert_eq!((actual.dev(), actual.ino()), (lock.dev(), lock.ino()));
            assert!(matches!(
                FileOwner::open_versioned(&owner_tmp.0, Reopen, Never, options),
                Err(Error::Busy)
            ));
            owner.close().unwrap();
            let reopened = FileOwner::open_versioned(&owner_tmp.0, Reopen, Never, options).unwrap();
            reopened.close().unwrap();
        });
        assert_eq!(tmp.log(), prefix);
        let installed =
            Metadata::decode_versioned(format, &fs::read(tmp.0.join(files::META)).unwrap())
                .unwrap();
        assert_eq!(installed.synchronized_sequence, meta.synchronized_sequence);
        assert_eq!(installed.synchronized_end, meta.synchronized_end);
        assert_eq!(installed.synchronized_crc, meta.synchronized_crc);
        let mut recovered = FileOwner::open_versioned(&tmp.0, Reopen, Never, options).unwrap();
        assert_eq!(recovered.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
        assert_eq!(recovered.get(b"b"), Ok(None));
        recovered.close().unwrap();
    }
}
