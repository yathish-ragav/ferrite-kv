use super::*;
use crate::command::execute_persistent;
use crate::{
    persistence::owner::{
        Durability::{Always, Everysec, Never},
        OpenMode::{Initialize, Reopen},
        tests::{NOW, Temp, before_append, fail_next_sync, process::Process},
    },
    storage::exclusive::INTERRUPT_APPLICATION,
};
use std::{
    future::Future,
    pin::Pin,
    sync::mpsc,
    task::{Context, Waker},
};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

fn trace_readiness(queue: &Queue, context: String) -> Arc<readiness::Trace> {
    let trace = readiness::Trace::new(context);
    assert!(queue.readiness.set(trace.clone()).is_ok());
    trace
}

async fn observe_readiness(
    receive: &mut oneshot::Receiver<()>,
    trace: &readiness::Trace,
    wait: Duration,
) -> Result<(), readiness::Snapshot> {
    match timeout(wait, receive).await {
        Ok(Ok(())) => Ok(()),
        result => {
            // Snapshot and report the first failure before requesting cutoff.
            let snapshot = trace.snapshot();
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "readiness failure {} result={result:?} budget={wait:?} {snapshot:?}",
                trace.context
            );
            Err(snapshot)
        }
    }
}

async fn require_readiness(
    mut receive: oneshot::Receiver<()>,
    trace: &readiness::Trace,
    queue: &Queue,
    tmp: &Temp,
    owner: &mut tokio::task::JoinHandle<Result<(), Error>>,
) {
    if let Err(first) = observe_readiness(&mut receive, trace, WAIT).await {
        tmp.preserve();
        queue.drain();
        drop(receive);
        let termination = timeout(WAIT, owner).await;
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr().lock(),
            "readiness cleanup {} result={termination:?} {:?}",
            trace.context,
            trace.snapshot()
        );
        panic!("owner readiness failed {} first={first:?}", trace.context);
    }
}

fn set(value: &'static str) -> Command {
    Command::Set {
        key: "k".into(),
        value: value.into(),
    }
}

// No executor drives these requests. A single manual poll reaches either
// permit acquisition or the reply slot. The queue length distinguishes them.
fn start(queue: &Queue, command: Command) -> Pin<Box<impl Future<Output = Option<Response>> + '_>> {
    let mut request = Box::pin(queue.execute(command));
    assert!(
        request
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    request
}

#[tokio::test]
async fn full_queue_counts_executing_turn_and_drains_abandoned_work_in_order() {
    let tmp = Arc::new(Temp::new());
    let queue = Queue::new().unwrap();
    let (ready, receive) = oneshot::channel();
    let (paused, entered) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    let file = tmp.open(Initialize, Everysec)?;
                    before_append(move || {
                        paused.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                    });
                    Ok(file)
                },
                ready,
            )
        })
    };
    timeout(WAIT, receive).await.unwrap().unwrap();
    let first = start(&queue, set("first"));
    timeout(WAIT, entered).await.unwrap().unwrap();
    drop(first);
    let read = start(&queue, Command::Get("k".into()));
    for _ in 0..14 {
        drop(start(&queue, set("last")));
    }
    assert_eq!(queue.lock().pending.len(), 15);
    assert_eq!(queue.slots.available_permits(), 0);
    drop(start(&queue, set("cancelled")));
    let waiting = start(&queue, set("cutoff"));
    queue.drain();
    assert_eq!(timeout(WAIT, waiting).await.unwrap(), None);
    assert_eq!(queue.lock().pending.len(), 15);
    release.send(()).unwrap();
    assert_eq!(
        timeout(WAIT, read).await.unwrap(),
        Some(Response::bulk("first"))
    );
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert_eq!(tmp.metadata().synchronized_sequence, 15);
    let mut db = tmp.open(Reopen, Never).unwrap();
    assert_eq!(db.get(b"k").unwrap().unwrap(), b"last".as_slice());
    db.close().unwrap();
}

#[tokio::test]
async fn reserved_permit_cannot_cross_cutoff_and_lost_reply_sender_is_fatal() {
    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    let all = queue
        .slots
        .clone()
        .try_acquire_many_owned(CAPACITY as u32)
        .unwrap();
    let waiting = start(&queue, set("cancelled"));
    drop(all);
    // Tokio has granted the slot, but the future has not resumed to insert.
    assert_eq!(queue.slots.available_permits(), CAPACITY - 1);
    drop(waiting);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert!(queue.lock().pending.is_empty());

    let permit = queue.slots.clone().try_acquire_owned().unwrap();
    queue.drain();
    assert!(!queue.handoff(Request {
        command: set("late"),
        reply: oneshot::channel().0,
        _permit: permit,
        enqueued: Instant::now(),
    }));
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert!(queue.lock().pending.is_empty());

    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    let lost = start(&queue, Command::DbSize);
    let queued = start(&queue, set("unstarted"));
    drop(queue.lock().pending.pop_front());
    assert_eq!(timeout(WAIT, lost).await.unwrap(), None);
    assert_eq!(timeout(WAIT, queued).await.unwrap(), None);
    assert!(*queue.shutdown().borrow());
    assert_eq!(queue.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn application_panic_and_barrier_failure_stop_reads_and_discard_unstarted_writes() {
    for panic in [false, true] {
        let tmp = Arc::new(Temp::new());
        let queue = Queue::new().unwrap();
        let (ready, receive) = oneshot::channel();
        let (paused, entered) = oneshot::channel();
        let (release, resume) = mpsc::sync_channel(1);
        let owner = {
            let queue = queue.clone();
            let tmp = tmp.clone();
            tokio::task::spawn_blocking(move || {
                queue.supervise_open(
                    || {
                        let file = tmp.open(Initialize, Always)?;
                        before_append(move || {
                            paused.send(()).unwrap();
                            resume.recv_timeout(WAIT).unwrap();
                            if panic {
                                INTERRUPT_APPLICATION.set(true);
                            } else {
                                fail_next_sync();
                            }
                        });
                        Ok(file)
                    },
                    ready,
                )
            })
        };
        timeout(WAIT, receive).await.unwrap().unwrap();
        let mutation = start(&queue, set("accepted"));
        timeout(WAIT, entered).await.unwrap().unwrap();
        let get = start(&queue, Command::Get("k".into()));
        let pending = start(&queue, set("unstarted"));
        release.send(()).unwrap();
        assert!(timeout(WAIT, owner).await.unwrap().unwrap().is_err());
        assert!(*queue.shutdown().borrow());
        for request in [mutation, get, pending] {
            assert_eq!(timeout(WAIT, request).await.unwrap(), None);
        }
        assert_eq!(queue.slots.available_permits(), CAPACITY);
        for command in [
            Command::Ping(None),
            Command::Echo("x".into()),
            Command::DbSize,
            set("late"),
        ] {
            assert_eq!(timeout(WAIT, queue.execute(command)).await.unwrap(), None);
        }
        assert_eq!(tmp.metadata().synchronized_sequence, 0);
        let mut db = tmp.open(Reopen, Always).unwrap();
        assert_eq!(db.get(b"k").unwrap().unwrap(), b"accepted".as_slice());
        assert_eq!(db.status().unwrap().0.sequence, 1);
        db.close().unwrap();
    }
}

#[test]
fn due_barrier_precedes_maintenance_and_saturated_fifo_without_reset() {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Everysec).unwrap();
    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    let start_time = Instant::now();
    NOW.set(Some(start_time));
    db.set(b"k", b"start").unwrap();
    let due = start_time + Duration::from_secs(1);
    for _ in 0..CAPACITY {
        drop(start(&queue, set("saturated")));
    }
    for i in 1..=9 {
        NOW.set(Some(start_time + Duration::from_millis(i * 100)));
        let Turn::Command(request) = queue.next(due, db.sync_deadline().unwrap()) else {
            panic!()
        };
        execute_persistent(request.command, &mut db).unwrap();
        drop(request._permit);
        drop(start(&queue, set("next")));
        assert_eq!(db.sync_deadline().unwrap(), Some(due));
    }
    NOW.set(Some(due));
    assert_eq!(tmp.metadata().synchronized_sequence, 0);
    assert!(matches!(
        queue.next(due, db.sync_deadline().unwrap()),
        Turn::Sync
    ));
    db.sync_if_due().unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 10);
    assert!(matches!(
        queue.next(due, db.sync_deadline().unwrap()),
        Turn::Maintain
    ));
    db.maintain().unwrap();
    assert_eq!(queue.lock().pending.len(), CAPACITY);
    queue.drain();
    queue.drive(&mut db).unwrap();
    db.close().unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 26);
    NOW.set(None);
}

#[test]
fn recovery_cancellation_at_read_boundary_discards_state_and_never_publishes() {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Never).unwrap();
    db.set(b"k", b"v").unwrap();
    db.close().unwrap();
    let previous = tmp.metadata();
    let queue = Queue::new().unwrap();
    let observer = queue.clone();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let (ready, mut receive) = oneshot::channel();
    queue
        .supervise_open(
            || {
                FileOwner::open_observed(
                    &tmp.0,
                    Reopen,
                    Always,
                    Default::default(),
                    Default::default(),
                    SystemClock,
                    Some(Box::new(move || {
                        if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 3 {
                            observer.drain();
                        }
                        observer.progress()
                    })),
                )
            },
            ready,
        )
        .unwrap();
    assert!(receive.try_recv().is_err());
    assert_eq!(tmp.metadata(), previous);
    assert!(*queue.shutdown().borrow());
    tmp.open(Reopen, Always).unwrap().close().unwrap();
}

#[test]
fn arrivals_do_not_feed_watchdog_and_progress_cannot_extend_drain() {
    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    let idle = Instant::now() + MAINTENANCE;
    queue.lock().progress = idle;
    assert_eq!(queue.lock().deadline(), idle + WATCHDOG);
    drop(start(&queue, Command::DbSize));
    let active = queue.lock().deadline();
    assert!(active <= idle + WATCHDOG);
    drop(start(&queue, set("pending")));
    assert_eq!(queue.lock().deadline(), active);
    queue.drain();
    let end = queue.lock().drain_by.unwrap();
    queue.lock().progress = end - Duration::from_secs(1);
    assert_eq!(queue.lock().deadline(), end);
    queue.drain();
    assert_eq!(queue.lock().drain_by, Some(end));
}

#[test]
fn stalled_recovery_and_drain_force_process_failure_without_detaching() {
    const CHILD: &str = "FERRITE_TEST_STALL_CHILD";
    if let Ok(mode) = std::env::var(CHILD) {
        let queue = Queue::new().unwrap();
        let (ready, _receive) = oneshot::channel();
        // Hold the actual owner inside open. Move only the monitored
        // timestamp, leaving the watchdog and process exit path intact.
        let result = queue.supervise_open(
            || {
                if mode == "drain" {
                    queue.drain();
                    queue.lock().drain_by = Some(Instant::now());
                } else {
                    queue.lock().progress = Instant::now() - WATCHDOG;
                }
                queue.monitor.notify_one();
                thread::park_timeout(WAIT);
                Err(Error::Invariant)
            },
            ready,
        );
        panic!("watchdog failed to terminate process: {result:?}");
    }
    let tmp = Temp::new();
    for mode in ["recovery", "drain"] {
        let mut child = Process::launch(&tmp, mode, |command| {
            command.env(CHILD, mode);
        });
        assert_eq!(child.finish(false).unwrap().code(), Some(1));
    }
}

#[tokio::test]
async fn final_everysec_barrier_failure_is_reported_after_successful_reply() {
    let tmp = Arc::new(Temp::new());
    let queue = Queue::new().unwrap();
    let (ready, receive) = oneshot::channel();
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    let file = tmp.open(Initialize, Everysec)?;
                    // Freeze before the first dirty append. Only close can sync.
                    NOW.set(Some(Instant::now()));
                    fail_next_sync();
                    Ok(file)
                },
                ready,
            )
        })
    };
    timeout(WAIT, receive).await.unwrap().unwrap();
    assert_eq!(
        timeout(WAIT, queue.execute(set("dirty"))).await.unwrap(),
        Some(Response::simple_string("OK"))
    );
    queue.drain();
    assert!(matches!(
        timeout(WAIT, owner).await.unwrap().unwrap(),
        Err(Error::Io(_))
    ));
    assert_eq!(tmp.metadata().synchronized_sequence, 0);
    let mut db = tmp.open(Reopen, Never).unwrap();
    assert_eq!(db.get(b"k").unwrap().unwrap(), b"dirty".as_slice());
    db.close().unwrap();
}

#[tokio::test]
async fn paused_mutation_excludes_followers_and_preserves_admission_order_on_drain() {
    use crate::{
        persistence::{
            Effect, HEADER_BYTES, PROLOGUE_BYTES, RecordHeader, decode_record,
            owner::tests::{after_apply, before_apply},
        },
        storage::{ShardCount, StorageLimits},
    };
    for shards in [1, 3, 16, 64] {
        for (index, boundary) in [before_append, before_apply, after_apply]
            .into_iter()
            .enumerate()
        {
            let tmp = Arc::new(Temp::new());
            let queue = Queue::new().unwrap();
            let boundary_name = ["before_append", "before_apply", "after_apply"][index];
            let trace = trace_readiness(
                &queue,
                format!(
                    "format=V1 policy=Always shards={shards} boundary={boundary_name} fixture={}",
                    tmp.0.display()
                ),
            );
            let (ready, receive) = oneshot::channel();
            let (paused, entered) = oneshot::channel();
            let (release, resume) = mpsc::sync_channel(1);
            let mut owner = {
                let queue = queue.clone();
                let tmp = tmp.clone();
                tokio::task::spawn_blocking(move || {
                    queue.supervise_open(
                        || {
                            let db = FileOwner::open(
                                &tmp.0,
                                Initialize,
                                Always,
                                StorageLimits {
                                    max_entries: 2,
                                    max_payload_bytes: 4,
                                },
                                ShardCount::new(shards).unwrap(),
                            )?;
                            readiness::start(readiness::Stage::FixturePreparation);
                            boundary(move || {
                                paused.send(()).unwrap();
                                resume.recv_timeout(WAIT).unwrap();
                            });
                            readiness::end(readiness::Stage::FixturePreparation);
                            Ok(db)
                        },
                        ready,
                    )
                })
            };
            require_readiness(receive, &trace, &queue, &tmp, &mut owner).await;
            let first = start(&queue, set("v"));
            timeout(WAIT, entered).await.unwrap().unwrap();
            drop(first);
            let put = |key: &'static str| Command::Set {
                key: key.into(),
                value: "x".into(),
            };
            let expire = |seconds| Command::Expire {
                key: "k".into(),
                seconds,
            };
            let cases = [
                (Command::Get("k".into()), Response::bulk("v")),
                (put("b"), Response::simple_string("OK")),
                (
                    put("c"),
                    Response::error("ERR storage entry limit exceeded"),
                ),
                (Command::DbSize, Response::integer(2)),
                (expire(3600), Response::integer(1)),
                (
                    set("too big"),
                    Response::error("ERR storage payload limit exceeded"),
                ),
                (expire(7200), Response::integer(1)),
                (Command::DbSize, Response::integer(2)),
                (
                    Command::Exists(vec!["k".into(), "k".into(), "b".into()]),
                    Response::integer(3),
                ),
                (
                    Command::Del(vec!["b".into(), "k".into(), "b".into()]),
                    Response::integer(2),
                ),
                (Command::DbSize, Response::integer(0)),
                (put("c"), Response::simple_string("OK")),
            ];
            let replies = cases.map(|(command, expected)| (start(&queue, command), expected));
            queue.drain();
            assert_eq!(queue.lock().pending.len(), replies.len());
            assert_eq!(tmp.metadata().synchronized_sequence, 0);
            release.send(()).unwrap();
            for (reply, expected) in replies {
                assert_eq!(timeout(WAIT, reply).await.unwrap(), Some(expected));
            }
            timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
            assert_eq!(queue.slots.available_permits(), CAPACITY);
            assert_eq!(tmp.metadata().synchronized_sequence, 6);

            let log = std::fs::read(tmp.0.join("data.aof")).unwrap();
            let mut bytes = &log[PROLOGUE_BYTES..];
            for sequence in 1..=6 {
                let header = RecordHeader::decode(&bytes[..HEADER_BYTES]).unwrap();
                let (record, rest) = bytes.split_at(header.record_len().unwrap());
                let expected = match sequence {
                    1 => Effect::Set {
                        key: b"k",
                        value: b"v",
                    },
                    2 => Effect::Set {
                        key: b"b",
                        value: b"x",
                    },
                    3 | 4 => Effect::PexpireAt {
                        key: b"k",
                        deadline: header.time as i64
                            + if sequence == 3 { 3_600_000 } else { 7_200_000 },
                    },
                    5 => Effect::Del(vec![b"b", b"k"]),
                    6 => Effect::Set {
                        key: b"c",
                        value: b"x",
                    },
                    _ => unreachable!(),
                };
                assert_eq!(header.sequence, sequence);
                assert_eq!(decode_record(record).unwrap().effect, expected);
                bytes = rest;
            }
            assert!(bytes.is_empty());
            let mut db = tmp.open(Reopen, Never).unwrap();
            assert_eq!(db.dbsize(), Ok(1));
            assert_eq!(db.get(b"c").unwrap().as_deref(), Some(&b"x"[..]));
            db.close().unwrap();
        }
    }
}

fn wire(args: &[&[u8]]) -> Vec<u8> {
    let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        bytes.extend(format!("${}\r\n", arg.len()).bytes());
        bytes.extend_from_slice(arg);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes
}

async fn tcp_pair() -> (tokio::net::TcpStream, tokio::net::TcpStream) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    (client, listener.accept().await.unwrap().0)
}

async fn auth_exchange(client: &mut tokio::net::TcpStream, wire: &[u8], expected: &[u8]) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    timeout(WAIT, client.write_all(wire))
        .await
        .unwrap()
        .unwrap();
    let mut response = vec![0; expected.len()];
    timeout(WAIT, client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response == expected, "unexpected security reply");
}

#[tokio::test]
async fn authentication_is_local_even_with_every_fifo_permit_occupied() {
    use crate::{
        config::SecurityPolicy,
        server::connection::{Database, handle},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    for _ in 0..CAPACITY {
        drop(start(&queue, set("queued")));
    }
    let before = QUEUE_CALLS.get();
    assert_eq!(queue.slots.available_permits(), 0);
    let (mut client, socket) = tcp_pair().await;
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig::default();
    let mut handler = Box::pin(handle(
        socket,
        &config,
        Database::Persistent(&queue),
        queue.shutdown(),
        &policy,
        tokio::time::Instant::now(),
    ));
    let exchange = async {
        auth_exchange(
            &mut client,
            &[
                wire(&[b"GET", b"k"]),
                wire(&[b"PING"]),
                wire(&[b"INFO"]),
                wire(&[b"AUTH", b"wrong"]),
                wire(&[b"AUTH", &[b'a'; 64]]),
                wire(&[b"AUTH", &[b'a'; 64]]),
                wire(&[b"INFO", b"persistence"]),
                wire(&[b"CONFIG", b"GET", b"appendonly"]),
                wire(&[b"COMMAND"]),
            ]
            .concat(),
            &[
                b"-NOAUTH Authentication required.\r\n".repeat(3),
                b"-WRONGPASS invalid username-password pair\r\n+OK\r\n+OK\r\n".to_vec(),
                b"$30\r\n# Persistence\r\naof_enabled:1\r\n\r\n".to_vec(),
                b"*2\r\n$10\r\nappendonly\r\n$3\r\nyes\r\n".to_vec(),
                crate::command::metadata::fixtures::COMMAND_REPLY.to_vec(),
            ]
            .concat(),
        )
        .await;
    };
    {
        tokio::pin!(exchange);
        tokio::select! {
            biased;
            _ = &mut handler => panic!("handler closed early"),
            _ = &mut exchange => {}
        }
    }
    assert_eq!(QUEUE_CALLS.get(), before);
    assert_eq!(queue.lock().pending.len(), CAPACITY);
    assert_eq!(queue.slots.available_permits(), 0);
    // Wait for the authorized command to enter Queue::execute, but it
    // cannot hand off until a permit becomes available.
    client
        .write_all(&wire(&[b"SET", b"k", b"new"]))
        .await
        .unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    timeout(WAIT, async {
        while QUEUE_CALLS.get() == before {
            assert!(handler.as_mut().poll(&mut cx).is_pending());
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(queue.lock().pending.len(), CAPACITY);
    queue.drain();
    timeout(WAIT, handler).await.unwrap();
    assert_eq!(queue.lock().pending.len(), CAPACITY);
    assert_eq!(
        timeout(WAIT, client.read(&mut [0])).await.unwrap().unwrap(),
        0
    );
    queue.stop(true);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn denied_frames_do_not_observe_owner_clock_or_change_persistent_bytes() {
    use crate::{
        config::SecurityPolicy,
        persistence::{Effect, decode_record},
        server::connection::{Database, handle},
        storage::{Clock, ShardCount, StorageLimits, Ttl},
    };
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Default)]
    struct Manual {
        now: AtomicU64,
        reads: AtomicUsize,
    }
    impl Clock for Arc<Manual> {
        fn unix_ms(&self) -> Option<u64> {
            self.reads.fetch_add(1, SeqCst);
            Some(self.now.load(SeqCst))
        }
    }

    for policy in [Always, Everysec, Never] {
        let tmp = Temp::new();
        let clock = Arc::new(Manual::default());
        clock.now.store(1000, SeqCst);
        NOW.set(Some(Instant::now()));
        let open = |mode| {
            FileOwner::open_observed(
                &tmp.0,
                mode,
                policy,
                StorageLimits::default(),
                ShardCount::default(),
                clock.clone(),
                None,
            )
            .unwrap()
        };
        let mut owner = open(Initialize);
        owner.set(b"permanent", b"v").unwrap();
        owner.set(b"volatile", b"x").unwrap();
        assert!(owner.expire(b"volatile", 1).unwrap());
        owner.close().unwrap();
        // Recovery supplies a clean barrier even for Never. No scheduled
        // sync or maintenance runs during the isolated request experiment.
        let mut owner = open(Reopen);
        clock.now.store(2000, SeqCst);
        let (prefix, metadata) = owner.status().unwrap();
        let reads = clock.reads.load(SeqCst);
        let aof_path = tmp.0.join("data.aof");
        let meta_path = tmp.0.join("data.meta");
        let aof = std::fs::read(&aof_path).unwrap();
        let meta = std::fs::read(&meta_path).unwrap();

        let queue = Queue::new().unwrap();
        assert!(queue.publish());
        let before = QUEUE_CALLS.get();
        let config = ServerConfig::default();
        let security = SecurityPolicy::synthetic();
        let (mut client, socket) = tcp_pair().await;
        let mut handler = Box::pin(handle(
            socket,
            &config,
            Database::Persistent(&queue),
            queue.shutdown(),
            &security,
            tokio::time::Instant::now(),
        ));
        let pipeline = [
            wire(&[b"GET", b"volatile"]),
            wire(&[b"SET", b"permanent", b"bad"]),
            wire(&[b"DEL", b"volatile"]),
            wire(&[b"EXPIRE", b"volatile", b"0"]),
            wire(&[b"CONFIG", b"GET", b"save"]),
            wire(&[b"AUTH", b"wrong"]),
            wire(&[b"AUTH", &[b'a'; 64]]),
            wire(&[b"AUTH", &[b'a'; 64]]),
            wire(&[b"INFO"]),
            wire(&[b"CONFIG", b"GET", b"save"]),
            wire(&[b"CONFIG", b"GET", b"appendonly"]),
            wire(&[b"COMMAND"]),
            wire(&[b"CONFIG", b"SET", b"requirepass", b"bad"]),
        ]
        .concat();
        let expected = [
            b"-NOAUTH Authentication required.\r\n".repeat(5),
            b"-WRONGPASS invalid username-password pair\r\n+OK\r\n+OK\r\n".to_vec(),
            b"$66\r\n# Server\r\nserver_name:ferrite-kv\r\n\r\n# Persistence\r\naof_enabled:1\r\n\r\n".to_vec(),
            b"*2\r\n$4\r\nsave\r\n$0\r\n\r\n".to_vec(),
            b"*2\r\n$10\r\nappendonly\r\n$3\r\nyes\r\n".to_vec(),
            crate::command::metadata::fixtures::COMMAND_REPLY.to_vec(),
            b"-ERR unsupported command\r\n".to_vec(),
        ].concat();
        let exchange = auth_exchange(&mut client, &pipeline, &expected);
        {
            tokio::pin!(exchange);
            tokio::select! {
                biased;
                _ = &mut handler => panic!("handler closed early"),
                _ = &mut exchange => {}
            }
        }
        // Framing failures before and after login must bypass FIFO admission,
        // even when the suffix is a complete authorized mutation.
        for authorized in [false, true] {
            let (mut peer, socket) = tcp_pair().await;
            let login = if authorized {
                wire(&[b"AUTH", &[b'a'; 64]])
            } else {
                Vec::new()
            };
            let wire = [
                login,
                b"*1\r\n$1\r\nx!".to_vec(),
                wire(&[b"SET", b"permanent", b"forbidden"]),
            ]
            .concat();
            let expected = if authorized {
                b"+OK\r\n-ERR protocol error\r\n".as_slice()
            } else {
                b"-ERR protocol error\r\n".as_slice()
            };
            timeout(WAIT, async {
                tokio::join!(
                    handle(
                        socket,
                        &config,
                        Database::Persistent(&queue),
                        queue.shutdown(),
                        &security,
                        tokio::time::Instant::now()
                    ),
                    async {
                        auth_exchange(&mut peer, &wire, expected).await;
                        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
                    }
                );
            })
            .await
            .unwrap();
        }
        assert_eq!(QUEUE_CALLS.get(), before);
        assert_eq!(queue.slots.available_permits(), CAPACITY);
        assert!(queue.lock().pending.is_empty());
        assert_eq!(clock.reads.load(SeqCst), reads);
        assert_eq!(owner.status().unwrap(), (prefix, metadata));
        assert!(std::fs::read(&aof_path).unwrap() == aof);
        assert!(std::fs::read(&meta_path).unwrap() == meta);

        client
            .write_all(&wire(&[b"SET", b"permanent", b"next"]))
            .await
            .unwrap();
        let request = timeout(WAIT, async {
            loop {
                assert!(
                    handler
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                if let Some(request) = queue.lock().pending.pop_front() {
                    break request;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(QUEUE_CALLS.get(), before + 1);
        assert_eq!(queue.slots.available_permits(), CAPACITY - 1);
        let result = execute_persistent(request.command, &mut owner).unwrap();
        assert_eq!(result, Response::simple_string("OK"));
        request.reply.send((result, false)).unwrap();
        drop(request._permit);
        assert_eq!(queue.slots.available_permits(), CAPACITY);
        let next = std::fs::read(&aof_path).unwrap();
        let record = decode_record(&next[aof.len()..]).unwrap();
        assert_eq!(record.header.sequence, prefix.sequence + 1);
        assert_eq!(
            record.effect,
            Effect::Set {
                key: b"permanent",
                value: b"next"
            }
        );
        queue.drain();
        timeout(WAIT, handler).await.unwrap();
        assert_eq!(owner.get(b"permanent").unwrap().unwrap().as_ref(), b"next");
        assert_eq!(owner.get(b"volatile").unwrap().unwrap().as_ref(), b"x");
        assert_eq!(owner.ttl(b"volatile").unwrap(), Ttl::RemainingMillis(0));
        owner.close().unwrap();
        for _ in 0..2 {
            let mut reopened = open(Reopen);
            assert_eq!(
                reopened.get(b"permanent").unwrap().unwrap().as_ref(),
                b"next"
            );
            assert_eq!(reopened.get(b"volatile").unwrap().unwrap().as_ref(), b"x");
            assert_eq!(reopened.status().unwrap().0.sequence, prefix.sequence + 1);
            reopened.close().unwrap();
        }
        NOW.set(None);
    }
}

#[tokio::test]
async fn composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies() {
    use crate::persistence::{
        Format,
        owner::tests::{after_apply, before_apply, memory::options},
    };
    for policy in [Always, Everysec, Never] {
        for (index, boundary) in [before_append, before_apply, after_apply]
            .into_iter()
            .enumerate()
        {
            let tmp = Arc::new(Temp::new());
            let queue = Queue::new().unwrap();
            let boundary_name = ["before_append", "before_apply", "after_apply"][index];
            let trace = trace_readiness(
                &queue,
                format!(
                    "format=V2 policy={policy:?} shards=1 boundary={boundary_name} fixture={}",
                    tmp.0.display()
                ),
            );
            let (ready, receive) = oneshot::channel();
            let (paused, entered) = oneshot::channel();
            let (release, resume) = mpsc::sync_channel(1);
            let mut owner = {
                let queue = queue.clone();
                let tmp = tmp.clone();
                tokio::task::spawn_blocking(move || {
                    queue.supervise_open(
                        || {
                            let mut file = FileOwner::open_versioned(
                                &tmp.0,
                                Initialize,
                                policy,
                                options(Format::V2, true),
                            )?;
                            readiness::start(readiness::Stage::FixturePreparation);
                            file.set(b"a", b"x")?;
                            boundary(move || {
                                paused.send(()).unwrap();
                                resume.recv_timeout(WAIT).unwrap();
                            });
                            readiness::end(readiness::Stage::FixturePreparation);
                            Ok(file)
                        },
                        ready,
                    )
                })
            };
            require_readiness(receive, &trace, &queue, &tmp, &mut owner).await;
            let first = start(&queue, set("v"));
            timeout(WAIT, entered).await.unwrap().unwrap();
            drop(first);
            let victim = start(&queue, Command::Get("a".into()));
            let target = start(&queue, Command::Get("k".into()));
            for _ in 0..13 {
                drop(start(&queue, Command::DbSize));
            }
            assert_eq!(queue.slots.available_permits(), 0);
            assert_eq!(queue.lock().pending.len(), 15);
            drop(start(&queue, set("cancelled")));
            let waiting = start(&queue, set("cutoff"));
            queue.drain();
            assert_eq!(timeout(WAIT, waiting).await.unwrap(), None);
            release.send(()).unwrap();
            assert_eq!(timeout(WAIT, victim).await.unwrap(), Some(Response::null()));
            assert_eq!(
                timeout(WAIT, target).await.unwrap(),
                Some(Response::bulk("v"))
            );
            timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
            assert_eq!(queue.slots.available_permits(), CAPACITY);
            let mut db =
                FileOwner::open_versioned(&tmp.0, Reopen, Never, options(Format::V2, false))
                    .unwrap();
            assert_eq!(db.status().unwrap().0.sequence, 2);
            assert_eq!(db.get(b"a"), Ok(None));
            assert_eq!(db.get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
            db.close().unwrap();
        }
    }
}

#[tokio::test]
async fn composite_acknowledgement_waits_for_always_barrier_and_everysec_drain() {
    use crate::persistence::{
        Format, Metadata,
        owner::tests::{before_sync, memory::options},
    };
    for policy in [Always, Everysec] {
        let tmp = Arc::new(Temp::new());
        let queue = Queue::new().unwrap();
        let (ready, receive) = oneshot::channel();
        let (paused, entered) = oneshot::channel();
        let (release, resume) = mpsc::sync_channel(1);
        let owner = {
            let queue = queue.clone();
            let tmp = tmp.clone();
            tokio::task::spawn_blocking(move || {
                queue.supervise_open(
                    || {
                        let mut file = FileOwner::open_versioned(
                            &tmp.0,
                            Initialize,
                            policy,
                            options(Format::V2, true),
                        )?;
                        NOW.set(Some(Instant::now()));
                        file.set(b"a", b"x")?;
                        before_sync(move || {
                            paused.send(()).unwrap();
                            resume.recv_timeout(WAIT).unwrap();
                        });
                        Ok(file)
                    },
                    ready,
                )
            })
        };
        timeout(WAIT, receive).await.unwrap().unwrap();
        let mut mutation = start(&queue, set("v"));
        if policy == Everysec {
            assert_eq!(
                timeout(WAIT, &mut mutation).await.unwrap(),
                Some(Response::simple_string("OK"))
            );
            queue.drain();
        }
        timeout(WAIT, entered).await.unwrap().unwrap();
        let metadata = Metadata::decode_versioned(
            Format::V2,
            &std::fs::read(tmp.0.join("data.meta")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            metadata.synchronized_sequence,
            if policy == Always { 1 } else { 0 }
        );
        if policy == Always {
            assert!(
                mutation
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            queue.drain();
        }
        release.send(()).unwrap();
        if policy == Always {
            assert_eq!(
                timeout(WAIT, mutation).await.unwrap(),
                Some(Response::simple_string("OK"))
            );
        }
        timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
        assert_eq!(queue.slots.available_permits(), CAPACITY);
        let metadata = Metadata::decode_versioned(
            Format::V2,
            &std::fs::read(tmp.0.join("data.meta")).unwrap(),
        )
        .unwrap();
        assert_eq!(metadata.synchronized_sequence, 2);
    }
}

#[test]
fn composite_stalled_barrier_watchdog_terminates_and_recovery_is_atomic() {
    use crate::persistence::{
        Format,
        owner::tests::{before_sync, memory::options},
    };
    const CHILD: &str = "FERRITE_TEST_COMPOSITE_STALL";
    let settings = options(Format::V2, true);
    if let Some(path) = std::env::var_os(CHILD) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let queue = Queue::new().unwrap();
            let (ready, receive) = oneshot::channel();
            let owner = {
                let queue = queue.clone();
                tokio::task::spawn_blocking(move || {
                    queue.supervise_open(
                        || {
                            let file = FileOwner::open_versioned(
                                std::path::Path::new(&path),
                                Reopen,
                                Always,
                                settings,
                            )?;
                            let queue = queue.clone();
                            before_sync(move || {
                                queue.drain();
                                queue.lock().drain_by = Some(Instant::now());
                                queue.monitor.notify_one();
                                thread::park_timeout(WAIT);
                            });
                            Ok(file)
                        },
                        ready,
                    )
                })
            };
            timeout(WAIT, receive).await.unwrap().unwrap();
            let reply = queue.execute(set("v")).await;
            panic!(
                "stalled composite escaped watchdog: {reply:?}, {:?}",
                owner.await
            );
        });
        return;
    }
    let tmp = Temp::new();
    let mut db = FileOwner::open_versioned(&tmp.0, Initialize, Always, settings).unwrap();
    db.set(b"a", b"x").unwrap();
    db.close().unwrap();
    let mut child = Process::launch(&tmp, "composite-stall", |command| {
        command.env(CHILD, &tmp.0);
    });
    assert_eq!(child.finish(false).unwrap().code(), Some(1));
    let mut db = FileOwner::open_versioned(&tmp.0, Reopen, Never, settings).unwrap();
    assert_eq!(db.status().unwrap().0.sequence, 2);
    assert_eq!(db.get(b"a"), Ok(None));
    assert_eq!(db.get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
    db.close().unwrap();
}

#[tokio::test]
async fn readiness_timeout_captures_blocked_recovery_barrier_before_cancellation() {
    use crate::persistence::owner::tests::before_sync;
    use readiness::Stage;
    let tmp = Arc::new(Temp::new());
    let queue = Queue::new().unwrap();
    let trace = trace_readiness(
        &queue,
        format!(
            "format=V1 policy=Always shards=16 boundary=recovery_sync fixture={}",
            tmp.0.display()
        ),
    );
    let (ready, mut receive) = oneshot::channel();
    let (entered, paused) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    before_sync(move || {
                        entered.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                    });
                    tmp.open(Initialize, Always)
                },
                ready,
            )
        })
    };
    timeout(WAIT, paused).await.unwrap().unwrap();
    // The owner is blocked at the real sync checkpoint until explicitly
    // released. Even a zero-budget readiness observation must time out.
    let first = observe_readiness(&mut receive, &trace, Duration::ZERO)
        .await
        .unwrap_err();
    assert_eq!(first.active, Some(Stage::AofSync));
    assert_eq!(first.last, Some(Stage::ScratchReserve));
    assert_eq!(first.supervisor, 1);
    assert_eq!(first.owner, 1);
    queue.drain();
    drop(receive);
    release.send(()).unwrap();
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    let final_state = trace.snapshot();
    assert_eq!(final_state.supervisor, 2);
    assert_eq!(final_state.owner, 2);
    assert_eq!(first.active, Some(Stage::AofSync));
}

#[tokio::test]
async fn authenticated_persistent_deadlines_isolate_buffered_mutations_and_release_connections() {
    use crate::{
        config::SecurityPolicy,
        persistence::{Effect, decode_record},
        server::{
            connection::{Database, handle},
            listener,
        },
    };
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpSocket, TcpStream},
        time::sleep,
    };

    // A panic or outer timeout must still cut off the supervised owner and
    // listener. Normal completion additionally checks both joins and permits.
    struct Drain(Arc<Queue>);
    impl Drop for Drain {
        fn drop(&mut self) {
            self.0.drain();
        }
    }

    let tmp = Arc::new(Temp::new());
    let queue = Queue::new().unwrap();
    let _drain = Drain(queue.clone());
    let (ready, receive) = oneshot::channel();
    let trace = trace_readiness(
        &queue,
        "M7C authenticated V1/always transport deadlines".into(),
    );
    let payload_len = crate::protocol::DecoderLimits::default().max_bulk_bytes;
    let mut owner = {
        let tmp = tmp.clone();
        let queue = queue.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    let mut file = tmp.open(Initialize, Always)?;
                    file.set(b"blob", &vec![b'x'; payload_len])?;
                    file.set(b"guard", b"good")?;
                    Ok(file)
                },
                ready,
            )
        })
    };
    require_readiness(receive, &trace, &queue, &tmp, &mut owner).await;
    let journal_path = tmp.0.join("data.aof");
    let initial = std::fs::read(&journal_path).unwrap();
    assert_eq!(tmp.metadata().synchronized_sequence, 2);

    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        max_connections: 2,
        frame_assembly_timeout: Duration::from_millis(400),
        response_write_timeout: Duration::from_millis(300),
        ..ServerConfig::default()
    };
    // Match the accepted shared backpressure fixture: buffers are set before
    // the TCP handshake so a 1 MiB response cannot fit while reading stops.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(4096).unwrap();
    socket.bind(config.bind_addr).unwrap();
    let listener = socket.listen(2).unwrap();
    let address = listener.local_addr().unwrap();
    let login = wire(&[b"AUTH", &[b'a'; 64]]);
    let pipeline = Arc::new(
        [
            login.clone(),
            wire(&[b"GET", b"blob"]),
            wire(&[b"SET", b"guard", b"forbidden"]),
        ]
        .concat(),
    );
    let (finished, mut completed) = tokio::sync::mpsc::channel(4);
    let server = {
        let handler_queue = queue.clone();
        let handler_config = config.clone();
        let policy = SecurityPolicy::synthetic();
        let accepted = AtomicUsize::new(0);
        let pipeline = pipeline.clone();
        tokio::spawn(listener::run_with_accept_time(
            listener,
            config,
            queue.shutdown(),
            move |stream, peer, at| {
                let index = accepted.fetch_add(1, Relaxed);
                let queue = handler_queue.clone();
                let config = handler_config.clone();
                let policy = policy.clone();
                let finished = finished.clone();
                let pipeline = pipeline.clone();
                async move {
                    if index == 2 {
                        // Establish the entire short AUTH/GET/SET pipeline in the
                        // receive queue before the handler reads its first frame.
                        // Peek leaves the exact bytes for the real decoder.
                        let mut peeked = vec![0; pipeline.len()];
                        timeout(WAIT, async {
                            loop {
                                let count = stream.peek(&mut peeked).await.unwrap();
                                assert!(count > 0);
                                if count == pipeline.len() {
                                    break;
                                }
                                tokio::task::yield_now().await;
                            }
                        })
                        .await
                        .unwrap();
                        assert!(peeked == *pipeline);
                    }
                    handle(
                        stream,
                        &config,
                        Database::Persistent(&queue),
                        queue.shutdown(),
                        &policy,
                        at,
                    )
                    .await;
                    finished.try_send(peer).unwrap();
                }
            },
        ))
    };

    let calls = QUEUE_CALLS.get();
    let mut observer = timeout(WAIT, TcpStream::connect(address))
        .await
        .unwrap()
        .unwrap();
    auth_exchange(&mut observer, &login, b"+OK\r\n").await;
    let mut partial = timeout(WAIT, TcpStream::connect(address))
        .await
        .unwrap()
        .unwrap();
    let partial_peer = partial.local_addr().unwrap();
    auth_exchange(
        &mut partial,
        &[
            login.clone(),
            wire(&[b"PING"]),
            b"*3\r\n$3\r\nSET\r\n$8\r\nassembly\r\n$4096\r\n".to_vec(),
        ]
        .concat(),
        b"+OK\r\n+PONG\r\n",
    )
    .await;
    // Incremental arrivals continue until the original assembly deadline.
    // A resetting deadline would instead keep this socket alive past WAIT.
    timeout(WAIT, async {
        let (mut reader, mut writer) = partial.split();
        let mut trailing = [0];
        let mut writes = 0;
        loop {
            tokio::select! {
                result = reader.read(&mut trailing) => {
                    assert_eq!(result.unwrap(), 0);
                    assert!(writes >= 2, "deadline fired before incremental arrivals");
                    break;
                }
                _ = sleep(Duration::from_millis(40)) => {
                    writer.write_all(b"a").await.unwrap();
                    writes += 1;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        timeout(WAIT, completed.recv()).await.unwrap(),
        Some(partial_peer)
    );
    assert_eq!(QUEUE_CALLS.get(), calls + 1);
    assert_eq!(std::fs::read(&journal_path).unwrap(), initial);
    assert_eq!(queue.slots.available_permits(), CAPACITY);

    // The observer still occupies one permit, so admitting another client
    // proves the assembly timeout released the other connection permit.
    let blocked_socket = TcpSocket::new_v4().unwrap();
    blocked_socket.set_recv_buffer_size(4096).unwrap();
    let mut blocked = timeout(WAIT, blocked_socket.connect(address))
        .await
        .unwrap()
        .unwrap();
    let blocked_peer = blocked.local_addr().unwrap();
    let expected = format!("+OK\r\n${payload_len}\r\n");
    auth_exchange(&mut blocked, &pipeline, expected.as_bytes()).await;
    assert!(
        timeout(Duration::from_millis(50), completed.recv())
            .await
            .is_err(),
        "connection closed before response-write deadline"
    );

    // Progress while the other client is blocked on the large GET reply.
    // The accepted buffered SET may not enter the FIFO behind that reply.
    auth_exchange(
        &mut observer,
        &[
            wire(&[b"GET", b"guard"]),
            wire(&[b"SET", b"peer", b"ok"]),
            wire(&[b"PING"]),
        ]
        .concat(),
        b"$4\r\ngood\r\n+OK\r\n+PONG\r\n",
    )
    .await;
    assert!(
        matches!(
            completed.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ),
        "blocked connection closed before independent progress"
    );
    assert_eq!(QUEUE_CALLS.get(), calls + 5);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert_eq!(
        timeout(WAIT, completed.recv()).await.unwrap(),
        Some(blocked_peer)
    );
    let mut received = Vec::new();
    timeout(
        WAIT,
        blocked
            .take((payload_len + 2) as u64)
            .read_to_end(&mut received),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        received.len() < payload_len + 2,
        "complete response fit in TCP buffers"
    );
    assert!(received.iter().all(|&byte| byte == b'x'));
    assert_eq!(QUEUE_CALLS.get(), calls + 5);

    // Once again both permits were occupied. Replacement must be admitted
    // while the observer remains authenticated on its original socket.
    let mut replacement = timeout(WAIT, TcpStream::connect(address))
        .await
        .unwrap()
        .unwrap();
    auth_exchange(
        &mut replacement,
        &[
            login,
            wire(&[b"GET", b"guard"]),
            wire(&[b"GET", b"peer"]),
            wire(&[b"GET", b"assembly"]),
        ]
        .concat(),
        b"+OK\r\n$4\r\ngood\r\n$2\r\nok\r\n$-1\r\n",
    )
    .await;
    assert_eq!(QUEUE_CALLS.get(), calls + 8);
    let committed = std::fs::read(&journal_path).unwrap();
    assert!(committed.starts_with(&initial));
    let record = decode_record(&committed[initial.len()..]).unwrap();
    assert_eq!(record.header.sequence, 3);
    assert_eq!(
        record.effect,
        Effect::Set {
            key: b"peer",
            value: b"ok"
        }
    );
    assert_eq!(tmp.metadata().synchronized_sequence, 3);
    queue.drain();
    timeout(WAIT, server).await.unwrap().unwrap().unwrap();
    timeout(WAIT, &mut owner).await.unwrap().unwrap().unwrap();
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert!(queue.lock().pending.is_empty());
    for client in [&mut observer, &mut replacement] {
        assert_eq!(
            timeout(WAIT, client.read(&mut [0])).await.unwrap().unwrap(),
            0
        );
    }
    let mut reopened = tmp.open(Reopen, Always).unwrap();
    assert_eq!(reopened.get(b"guard").unwrap().unwrap().as_ref(), b"good");
    assert_eq!(reopened.get(b"peer").unwrap().unwrap().as_ref(), b"ok");
    assert!(reopened.get(b"assembly").unwrap().is_none());
    assert_eq!(reopened.get(b"blob").unwrap().unwrap().len(), payload_len);
    assert_eq!(reopened.status().unwrap().0.sequence, 3);
    reopened.close().unwrap();
}

#[tokio::test]
async fn m7d_partial_composite_failure_discards_followers() {
    use crate::persistence::{
        Format,
        owner::tests::{fail_partial_apply_after, memory::options},
    };
    for policy in [Always, Everysec, Never] {
        let tmp = Arc::new(Temp::new());
        let mut initial =
            FileOwner::open_versioned(&tmp.0, Initialize, Always, options(Format::V2, true))
                .unwrap();
        initial.set(b"a", b"x").unwrap();
        initial.close().unwrap();
        let queue = Queue::new().unwrap();
        let (ready, receive) = oneshot::channel();
        let (paused, entered) = oneshot::channel();
        let (release, resume) = mpsc::sync_channel(1);
        let owner = {
            let queue = queue.clone();
            let tmp = tmp.clone();
            tokio::task::spawn_blocking(move || {
                queue.supervise_open(
                    || {
                        let file = FileOwner::open_versioned(
                            &tmp.0,
                            Reopen,
                            policy,
                            options(Format::V2, true),
                        )?;
                        fail_partial_apply_after(move || {
                            paused.send(()).unwrap();
                            resume.recv_timeout(WAIT).unwrap();
                        });
                        Ok(file)
                    },
                    ready,
                )
            })
        };
        timeout(WAIT, receive).await.unwrap().unwrap();
        let mutation = start(&queue, set("v"));
        timeout(WAIT, entered).await.unwrap().unwrap();
        let read = start(&queue, Command::Get("a".into()));
        let write = start(&queue, set("late"));
        release.send(()).unwrap();
        assert!(timeout(WAIT, owner).await.unwrap().unwrap().is_err());
        assert!(*queue.shutdown().borrow());
        for request in [mutation, read, write] {
            assert_eq!(timeout(WAIT, request).await.unwrap(), None);
        }
        assert_eq!(queue.slots.available_permits(), CAPACITY);
        let mut db =
            FileOwner::open_versioned(&tmp.0, Reopen, Never, options(Format::V2, false)).unwrap();
        assert_eq!(db.status().unwrap().0.sequence, 2);
        assert_eq!(db.get(b"a"), Ok(None));
        assert_eq!(db.get(b"k").unwrap().as_deref(), Some(b"v".as_slice()));
        db.close().unwrap();
    }
}

#[tokio::test]
async fn recovery_cutoff_prevents_publication_and_reopens_exact_state() {
    use crate::persistence::owner::tests::before_sync;
    let tmp = Arc::new(Temp::new());
    let mut initial = tmp.open(Initialize, Always).unwrap();
    initial.set(b"k", b"before").unwrap();
    initial.close().unwrap();
    let queue = Queue::new().unwrap();
    let (ready, mut receive) = oneshot::channel();
    let (entered, paused) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    before_sync(move || {
                        entered.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                    });
                    tmp.open(Reopen, Everysec)
                },
                ready,
            )
        })
    };
    timeout(WAIT, paused).await.unwrap().unwrap();
    assert!(matches!(
        receive.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    queue.drain();
    assert!(queue.execute(set("forbidden")).await.is_none());
    release.send(()).unwrap();
    assert!(timeout(WAIT, receive).await.unwrap().is_err());
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    let mut reopened = tmp.open(Reopen, Never).unwrap();
    assert_eq!(reopened.status().unwrap().0.sequence, 1);
    assert_eq!(reopened.dbsize().unwrap(), 1);
    assert_eq!(
        reopened.get(b"k").unwrap().as_deref(),
        Some(b"before".as_slice())
    );
    reopened.close().unwrap();
}

#[tokio::test]
async fn unexpected_fifo_semaphore_closure_fails_service() {
    let queue = Queue::new().unwrap();
    assert!(queue.publish());
    queue.slots.close();
    assert_eq!(queue.execute(set("forbidden")).await, None);
    assert!(*queue.shutdown().borrow());
    assert!(queue.lock().phase == Phase::Failed);
    assert!(queue.lock().pending.is_empty());
    assert_eq!(queue.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn listener_failure_stops_sessions_but_drains_healthy_owner() {
    use crate::{
        config::SecurityPolicy,
        server::{
            connection::{Database, handle},
            listener,
        },
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    let tmp = Arc::new(Temp::new());
    let queue = Queue::new().unwrap();
    let (ready, receive) = oneshot::channel();
    let (entered, paused) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    let file = tmp.open(Initialize, Everysec)?;
                    before_append(move || {
                        entered.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                    });
                    Ok(file)
                },
                ready,
            )
        })
    };
    timeout(WAIT, receive).await.unwrap().unwrap();
    drop(start(&queue, set("first")));
    timeout(WAIT, paused).await.unwrap().unwrap();
    drop(start(&queue, set("last")));
    assert_eq!(queue.lock().pending.len(), 1);
    assert_eq!(queue.slots.available_permits(), CAPACITY - 2);

    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let config = ServerConfig {
        bind_addr: address,
        ..ServerConfig::default()
    };
    let handler_config = config.clone();
    let handler_queue = queue.clone();
    let (fail, mut failed) = oneshot::channel();
    let server = listener::accept_loop(
        socket,
        config,
        queue.shutdown(),
        address,
        Some(|| queue.drain()),
        |listener, cx| {
            if Pin::new(&mut failed).poll(cx).is_ready() {
                return std::task::Poll::Ready(Err(std::io::Error::from_raw_os_error(
                    nix::errno::Errno::EBADF as i32,
                )));
            }
            listener.poll_accept(cx)
        },
        move |stream, _, accepted_at| {
            let queue = handler_queue.clone();
            let config = handler_config.clone();
            async move {
                handle(
                    stream,
                    &config,
                    Database::Persistent(&queue),
                    queue.shutdown(),
                    &SecurityPolicy::default(),
                    accepted_at,
                )
                .await;
            }
        },
    );
    let client = async {
        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"*1\r\n$4\r\nPING\r\n").await.unwrap();
        let mut pong = [0; 7];
        client.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"+PONG\r\n");
        fail.send(()).unwrap();
        let mut byte = [0];
        assert_eq!(client.read(&mut byte).await.unwrap(), 0);
    };
    let (result, ()) = timeout(WAIT, async { tokio::join!(server, client) })
        .await
        .unwrap();
    assert!(result.is_err());
    assert!(*queue.shutdown().borrow());
    assert!(queue.lock().phase == Phase::Draining);
    assert_eq!(queue.lock().pending.len(), 1);
    assert_eq!(queue.execute(set("forbidden")).await, None);
    release.send(()).unwrap();
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    assert_eq!(tmp.metadata().synchronized_sequence, 2);
    let mut reopened = tmp.open(Reopen, Never).unwrap();
    assert_eq!(reopened.status().unwrap().0.sequence, 2);
    assert_eq!(reopened.dbsize().unwrap(), 1);
    assert_eq!(
        reopened.get(b"k").unwrap().as_deref(),
        Some(b"last".as_slice())
    );
    reopened.close().unwrap();
}

#[test]
fn late_owner_completion_cannot_erase_expired_watchdog_or_drain_deadline() {
    const CHILD: &str = "FERRITE_TEST_LATE_PROGRESS_CHILD";
    if let Ok(mode) = std::env::var(CHILD) {
        let queue = Queue::new().unwrap();
        assert!(queue.publish());
        if mode == "drain" {
            queue.drain();
            queue.lock().drain_by = Some(Instant::now());
        } else {
            queue.lock().progress = Instant::now() - WATCHDOG;
        }
        // No monitor is running. The completion path itself must terminate
        // at the expired deadline before it can publish renewed progress.
        queue.progress();
        panic!("late owner completion escaped watchdog");
    }
    let tmp = Temp::new();
    for mode in ["progress", "drain"] {
        let mut child = Process::launch(&tmp, mode, |command| {
            command.env(CHILD, mode);
        });
        assert_eq!(child.finish(false).unwrap().code(), Some(1));
    }
}

#[tokio::test]
async fn m7f_full_fifo_scrape_abandonment_and_healthy_drain() {
    use crate::{
        config::SecurityPolicy,
        metrics::Field::*,
        persistence::{Format, ReplayOptions},
        server::listener::BoundListener,
        storage::{MemoryPolicy, ShardCount, StorageLimits},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };
    let tmp = Arc::new(Temp::new());
    let settings = PersistenceConfig {
        directory: tmp.0.clone(),
        mode: Initialize,
        policy: Never,
        format: Format::V1,
        memory: MemoryPolicy::default(),
    };
    let queue = Queue::observed(&settings).unwrap();
    let m = queue.metrics.as_ref().unwrap().clone();
    let (ready, receive) = oneshot::channel();
    let (paused, entered) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        tokio::task::spawn_blocking(move || {
            let observer = queue.clone();
            queue.supervise_open(
                || {
                    let file = FileOwner::open_with_metrics(
                        &settings.directory,
                        Initialize,
                        Never,
                        ReplayOptions {
                            format: Format::V1,
                            limits: StorageLimits {
                                max_entries: 1,
                                ..Default::default()
                            },
                            shards: ShardCount::default(),
                            policy: settings.memory,
                        },
                        SystemClock,
                        Some(Box::new(move || observer.progress())),
                        queue.metrics.clone(),
                    )?;
                    before_append(move || {
                        paused.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                    });
                    Ok(file)
                },
                ready,
            )
        })
    };
    timeout(WAIT, receive).await.unwrap().unwrap();
    let first = start(&queue, set("first"));
    timeout(WAIT, entered).await.unwrap().unwrap();
    drop(first);
    let result = start(&queue, Command::Get("k".into()));
    for _ in 0..13 {
        drop(start(&queue, set("last")));
    }
    drop(start(
        &queue,
        Command::Set {
            key: "other".into(),
            value: "rejected".into(),
        },
    ));
    drop(start(&queue, set("not-handed-off")));
    assert_eq!(m.get(QueueExecuting), 1);
    assert_eq!(m.get(QueuePending), 15);
    assert_eq!(m.get(QueueHandoffTotal), 16);
    assert_eq!(m.get(OrdinaryStartedTotal), 17);
    let log = std::fs::read(tmp.0.join("data.aof")).unwrap();
    let marker = std::fs::read(tmp.0.join("data.meta")).unwrap();
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let listener = BoundListener::bind(config, SecurityPolicy::default())
        .await
        .unwrap();
    let address = listener.test_endpoint();
    let server = tokio::spawn(listener.run_persistent(queue.clone()));
    timeout(WAIT, async {
        let mut client = TcpStream::connect(address).await.unwrap();
        // The queue mutex itself is also held by a separate fixture thread.
        // Collection must not touch it or the exhausted FIFO semaphore.
        let (locked, observed) = oneshot::channel();
        let (unlock, unlocked) = mpsc::sync_channel(1);
        let holder = {
            let queue = queue.clone();
            tokio::task::spawn_blocking(move || {
                let _guard = queue.lock();
                locked.send(()).unwrap();
                unlocked.recv_timeout(WAIT).unwrap();
            })
        };
        observed.await.unwrap();
        client
            .write_all(b"*2\r\n$4\r\nINFO\r\n$11\r\nreliability\r\n*1\r\n$4\r\nQUIT\r\n")
            .await
            .unwrap();
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        unlock.send(()).unwrap();
        holder.await.unwrap();
        let body = String::from_utf8(wire).unwrap();
        for expected in [
            "queue_pending:15\r\n",
            "queue_executing:1\r\n",
            "queue_handoff_total:16\r\n",
            "queue_turn_completed_total:0\r\n",
            "aof_appended_sequence:0\r\n",
            "ordinary_started_total:17\r\n",
        ] {
            assert!(body.contains(expected), "{expected}");
        }
        assert!(body.ends_with("\r\n+OK\r\n"));
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read(tmp.0.join("data.aof")).unwrap(), log);
    assert_eq!(std::fs::read(tmp.0.join("data.meta")).unwrap(), marker);
    queue.drain();
    release.send(()).unwrap();
    assert_eq!(
        timeout(WAIT, result).await.unwrap(),
        Some(Response::bulk("first"))
    );
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    timeout(WAIT, server).await.unwrap().unwrap().unwrap();
    assert_eq!(m.get(QueuePending), 0);
    assert_eq!(m.get(QueueExecuting), 0);
    assert_eq!(m.get(QueueTurnCompletedTotal), 16);
    assert_eq!(m.get(QueueReplyLostTotal), 15);
    assert_eq!(m.get(QueueDiscardedTotal), 0);
    assert_eq!(m.get(OrdinaryResultsTotal), 1);
    assert_eq!(m.get(AofAppendedSequence), 14);
    assert_eq!(m.get(AofAppliedSequence), 14);
    assert_eq!(m.get(AofDirtyRecords), 14);
    assert_eq!(m.get(StorageEntryRejectedTotal), 1);
    assert_eq!(m.get(OrdinaryRejectedTotal), 0);
    assert_eq!(m.get(OwnerPhase), MetricPhase::Stopped as u64);
    assert_eq!(m.get(OwnerFailuresTotal), 0);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn m7f_fatal_disposal_and_pre_handoff_cancellation() {
    use crate::{
        metrics::Field::*,
        persistence::{Format, owner::Durability},
    };
    let queue = Queue::with_metrics(Some(Arc::new(Metrics::persistent(
        Format::V1,
        Durability::Never,
    ))))
    .unwrap();
    let m = queue.metrics.as_ref().unwrap();
    assert!(queue.publish());
    let all = queue
        .slots
        .clone()
        .try_acquire_many_owned(CAPACITY as u32)
        .unwrap();
    drop(start(&queue, set("cancelled")));
    drop(all);
    assert_eq!(m.get(QueueHandoffTotal), 0);
    let first = start(&queue, set("one"));
    let second = start(&queue, set("two"));
    assert_eq!(m.get(QueuePending), 2);
    queue.stop(true);
    queue.stop(true);
    assert_eq!(timeout(WAIT, first).await.unwrap(), None);
    assert_eq!(timeout(WAIT, second).await.unwrap(), None);
    assert_eq!(m.get(QueueHandoffTotal), 2);
    assert_eq!(m.get(QueueDiscardedTotal), 2);
    assert_eq!(m.get(QueuePending), 0);
    assert_eq!(m.get(OrdinaryStartedTotal), 3);
    assert_eq!(m.get(OrdinaryResultsTotal), 0);
    assert_eq!(m.get(OwnerFailuresTotal), 1);
    assert_eq!(m.get(OwnerPhase), MetricPhase::Failed as u64);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn m7f_supervised_owner_barrier_failure_discards_unstarted_turns() {
    use crate::{
        metrics::Field::*,
        persistence::{Format, ReplayOptions},
        storage::{MemoryPolicy, ShardCount, StorageLimits},
    };
    let tmp = Temp::new();
    let m = Arc::new(Metrics::persistent(Format::V1, Always));
    let queue = Queue::with_metrics(Some(m.clone())).unwrap();
    let (ready, receive) = oneshot::channel();
    let (paused, entered) = oneshot::channel();
    let (release, resume) = mpsc::sync_channel(1);
    let owner = {
        let queue = queue.clone();
        let tmp = tmp.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    let file = FileOwner::open_with_metrics(
                        &tmp.0,
                        Initialize,
                        Always,
                        ReplayOptions {
                            format: Format::V1,
                            limits: StorageLimits::default(),
                            shards: ShardCount::default(),
                            policy: MemoryPolicy::default(),
                        },
                        SystemClock,
                        None,
                        queue.metrics.clone(),
                    )?;
                    before_append(move || {
                        paused.send(()).unwrap();
                        resume.recv_timeout(WAIT).unwrap();
                        fail_next_sync();
                    });
                    Ok(file)
                },
                ready,
            )
        })
    };
    timeout(WAIT, receive).await.unwrap().unwrap();
    let first = start(&queue, set("candidate"));
    timeout(WAIT, entered).await.unwrap().unwrap();
    let second = start(&queue, set("must-not-append"));
    release.send(()).unwrap();
    assert_eq!(timeout(WAIT, first).await.unwrap(), None);
    assert_eq!(timeout(WAIT, second).await.unwrap(), None);
    assert!(timeout(WAIT, owner).await.unwrap().unwrap().is_err());
    assert_eq!(m.get(OwnerFailuresTotal), 1);
    assert_eq!(m.get(OwnerPhase), MetricPhase::Failed as u64);
    assert_eq!(m.get(Field::Phase), MetricPhase::Failed as u64);
    assert_eq!(m.get(QueueHandoffTotal), 2);
    assert_eq!(m.get(QueueTurnCompletedTotal), 0);
    assert_eq!(m.get(QueueDiscardedTotal), 1);
    assert_eq!(m.get(QueueExecuting), 0);
    assert_eq!(m.get(QueuePending), 0);
    assert_eq!(m.get(AofAppendedSequence), 1);
    assert_eq!(m.get(AofAppliedSequence), 1);
    assert_eq!(m.get(AofSynchronizedSequence), 0);
    assert_eq!(m.get(AofBarrierFailuresTotal), 1);
    assert_eq!(m.get(OrdinaryResultsTotal), 0);
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    let mut reopened = tmp.open(Reopen, Never).unwrap();
    assert_eq!(
        reopened.get(b"k").unwrap().unwrap(),
        b"candidate".as_slice()
    );
    reopened.close().unwrap();
}

mod integrated;
