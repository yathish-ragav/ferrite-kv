use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use super::super::expiration::{reconcile, timed};
use super::*;
use crate::config::ServerConfig;
use crate::server::{connection::handle_connection, listener};

#[derive(Clone, Copy)]
enum Boundary {
    PartialDel,
    DelAccounting,
    InitialSet,
    FinalSet,
}

fn request(args: &[&[u8]]) -> Vec<u8> {
    let mut wire = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        wire.push(b'$');
        wire.extend(format!("{}\r\n", arg.len()).as_bytes());
        wire.extend_from_slice(arg);
        wire.extend_from_slice(b"\r\n");
    }
    wire
}

fn cancel<T>(
    handler: Pin<&mut impl Future<Output = ()>>,
    stop: &watch::Sender<bool>,
    lock: &Mutex<T>,
    guard: MutexGuard<'_, T>,
    grant_first: bool,
) {
    if grant_first {
        handoff(lock, guard);
    }
    stop.send(true).unwrap();
    // The biased shutdown branch must finish even with the blocker held.
    ready(handler);
}

async fn shutdown_at(boundary: Boundary, grant_first: bool) {
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        shutdown_grace_period: Duration::from_secs(1),
        ..ServerConfig::default()
    };
    let db =
        Arc::new(Store::with_shard_count(config.storage_limits, config.storage_shards).unwrap());
    let low = key_on(&db, 0, 1);
    let high = key_on(&db, 15, 2);
    let later = key_on(&db, 7, 3);
    db.set(&low, b"a").await.unwrap();
    let blocked = match boundary {
        Boundary::PartialDel | Boundary::DelAccounting => request(&[b"DEL", &high, &low, &high]),
        Boundary::InitialSet | Boundary::FinalSet => request(&[b"SET", &low, b"grown"]),
    };
    let pipeline = [
        request(&[b"SET", &high, b"b"]),
        blocked,
        request(&[b"SET", &later, b"x"]),
    ]
    .concat();
    let socket = listener::bind(&config).await.unwrap();
    let mut client = TcpStream::connect(socket.local_addr().unwrap())
        .await
        .unwrap();
    client.write_all(&pipeline).await.unwrap();

    let (stop, receiver) = watch::channel(false);
    let (finished, mut done) = mpsc::channel(1);
    let store = db.clone();
    let signal = stop.clone();
    let len = pipeline.len();
    let server = listener::run(
        socket,
        config.clone(),
        receiver.clone(),
        move |stream, _| {
            let (db, config, receiver) = (store.clone(), config.clone(), receiver.clone());
            let (stop, finished) = (signal.clone(), finished.clone());
            async move {
                let mut peek = vec![0; len];
                while stream.peek(&mut peek).await.unwrap() < len {
                    tokio::task::yield_now().await;
                }
                stream.writable().await.unwrap();
                let mut handler = pin!(handle_connection(stream, config, db.clone(), receiver));

                // Let the prefix commit and write its reply. Only the second
                // command needs shard 0. Its queued permit proves dispatch.
                let low = &db.shards[0].state;
                let high = &db.shards[15].state;
                let start = low.try_lock().unwrap();
                pending(handler.as_mut());
                handoff(low, start);
                assert_eq!(ready(pin!(db.dbsize())), 2);

                if matches!(boundary, Boundary::PartialDel) {
                    let guard = high.try_lock().unwrap();
                    pending(handler.as_mut());
                    assert!(low.try_lock().is_err());
                    cancel(handler.as_mut(), &stop, high, guard, grant_first);
                } else {
                    let guard = if matches!(boundary, Boundary::FinalSet) {
                        final_wait(&db, 0, handler.as_mut())
                    } else {
                        let guard = db.accounting.try_lock().unwrap();
                        pending(handler.as_mut());
                        assert!(low.try_lock().is_err());
                        if matches!(boundary, Boundary::DelAccounting) {
                            assert!(high.try_lock().is_err());
                        }
                        guard
                    };
                    assert_eq!((guard.entries, guard.payload_bytes), (2, 8));
                    cancel(handler.as_mut(), &stop, &db.accounting, guard, grant_first);
                }
                assert!(low.try_lock().is_ok() && high.try_lock().is_ok());
                finished.try_send(()).unwrap();
            }
        },
    );

    // The listener logs handler panics and can abort stalled handlers.
    // Require positive completion and request cleanup even on failure.
    let observe = async {
        let result = timeout(Duration::from_secs(2), done.recv()).await;
        stop.send_replace(true);
        result
    };
    let (result, completed) = tokio::join!(server, observe);
    result.unwrap();
    assert_eq!(completed.unwrap(), Some(()));
    assert_eq!(Arc::strong_count(&db), 1);

    let mut reply = [0; 5];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"+OK\r\n");
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    assert_eq!(db.get(&low).await, Some("a".into()));
    assert_eq!(db.get(&high).await, Some("b".into()));
    assert_eq!(db.get(&later).await, None);
    check_usage(&db, 2, 8).await;
    db.set(&later, b"x").await.unwrap();
    assert_eq!(db.del(&[high, low, later]).await, 3);
    check_usage(&db, 0, 0).await;
}

#[tokio::test]
async fn tcp_shutdown_during_partial_del() {
    for grant_first in [false, true] {
        within(shutdown_at(Boundary::PartialDel, grant_first)).await;
    }
}

#[tokio::test]
async fn tcp_shutdown_during_del_and_both_set_accounting_waits() {
    for boundary in [
        Boundary::DelAccounting,
        Boundary::InitialSet,
        Boundary::FinalSet,
    ] {
        for grant_first in [false, true] {
            within(shutdown_at(boundary, grant_first)).await;
        }
    }
}

async fn shutdown_during_expire(block_on_accounting: bool, grant_first: bool) {
    let (db, clock) = timed(16, 3, 12);
    let db = Arc::new(db);
    let low = key_on(&db, 0, 1);
    let high = key_on(&db, 15, 2);
    let later = key_on(&db, 7, 3);
    db.set(&low, b"a").await.unwrap();
    db.set(&high, b"b").await.unwrap();
    assert_eq!(db.expire(&low, 1).await, Ok(true));
    let pipeline = [
        request(&[b"EXPIRE", &high, b"2"]),
        request(&[b"EXPIRE", &low, b"0"]),
        request(&[b"SET", &later, b"x"]),
    ]
    .concat();
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        storage_limits: db.limits,
        shutdown_grace_period: Duration::from_secs(1),
        ..ServerConfig::default()
    };
    let socket = listener::bind(&config).await.unwrap();
    let mut client = TcpStream::connect(socket.local_addr().unwrap())
        .await
        .unwrap();
    client.write_all(&pipeline).await.unwrap();
    let (stop, receiver) = watch::channel(false);
    let (finished, mut done) = mpsc::channel(1);
    let store = db.clone();
    let signal = stop.clone();
    let len = pipeline.len();
    let server = listener::run(
        socket,
        config.clone(),
        receiver.clone(),
        move |stream, _| {
            let (db, config, receiver) = (store.clone(), config.clone(), receiver.clone());
            let (stop, finished) = (signal.clone(), finished.clone());
            let high = high.clone();
            async move {
                let mut peek = vec![0; len];
                while stream.peek(&mut peek).await.unwrap() < len {
                    tokio::task::yield_now().await;
                }
                stream.writable().await.unwrap();
                let mut handler = pin!(handle_connection(stream, config, db.clone(), receiver));
                let shard = &db.shards[0].state;
                // The prefix can commit on shard 15; the second EXPIRE queues on shard 0.
                let guard = shard.try_lock().unwrap();
                pending(handler.as_mut());
                assert_eq!(ready(pin!(db.ttl(&high))), Ttl::RemainingMillis(2000));
                if block_on_accounting {
                    handoff(shard, guard);
                    let guard = db.accounting.try_lock().unwrap();
                    pending(handler.as_mut());
                    assert!(shard.try_lock().is_err());
                    assert_eq!(
                        (guard.entries, guard.payload_bytes, guard.volatile),
                        (2, 8, 2)
                    );
                    cancel(handler.as_mut(), &stop, &db.accounting, guard, grant_first);
                } else {
                    cancel(handler.as_mut(), &stop, shard, guard, grant_first);
                }
                assert!(shard.try_lock().is_ok());
                assert!(db.accounting.try_lock().is_ok());
                finished.try_send(()).unwrap();
            }
        },
    );
    let observe = async {
        let result = timeout(Duration::from_secs(2), done.recv()).await;
        stop.send_replace(true);
        result
    };
    let (result, completed) = tokio::join!(server, observe);
    result.unwrap();
    assert_eq!(completed.unwrap(), Some(()));
    assert_eq!(Arc::strong_count(&db), 1);
    let mut reply = [0; 4];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b":1\r\n");
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    assert_eq!(db.ttl(&low).await, Ttl::RemainingMillis(1000));
    clock.set(1001);
    assert_eq!(db.ttl(&low).await, Ttl::Missing);
    // The committed prefix survives shutdown; no queued deletion or suffix applies.
    reconcile(&db, 1001, (2, 8, 2)).await;
    assert_eq!(db.get(&later).await, None);
    assert_eq!(db.expire(&low, 0).await, Ok(false));
    db.set(&later, b"x").await.unwrap();
    assert_eq!(db.del(&[later]).await, 1);
    reconcile(&db, 1001, (1, 4, 1)).await;
}

#[tokio::test]
async fn tcp_shutdown_cancels_queued_expire_after_committed_prefix() {
    for block_on_accounting in [false, true] {
        for grant_first in [false, true] {
            within(shutdown_during_expire(block_on_accounting, grant_first)).await;
        }
    }
}

#[tokio::test]
async fn authentication_gate_preserves_shared_locks_clock_and_expiration() {
    use super::super::expiration::timed;
    use crate::config::SecurityPolicy;
    use crate::server::connection::handle_connection_with_policy;

    within(async {
        let (db, clock) = timed(1, 8, 128);
        let db = Arc::new(db);
        clock.set(1000);
        db.set(b"permanent", b"v").await.unwrap();
        db.set(b"volatile", b"x").await.unwrap();
        assert!(db.expire(b"volatile", 1).await.unwrap());
        clock.set(2000); // Exact deadline equality is live.
        let before = clock.reads();
        let floor = db.clock.floor();
        let shard = &db.shards[0].state;
        let guard = shard.lock().await;
        let accounting = db.accounting.lock().await;
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..ServerConfig::default()
        };
        let listener = listener::bind(&config).await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        let (stop, receiver) = watch::channel(false);
        let handler = tokio::spawn(handle_connection_with_policy(
            socket,
            config,
            db.clone(),
            receiver,
            SecurityPolicy::synthetic(),
            tokio::time::Instant::now(),
        ));
        let before_calls = crate::command::EXECUTOR_CALLS.get();
        let denied = [
            request(&[b"GET", b"volatile"]),
            request(&[b"SET", b"permanent", b"bad"]),
            request(&[b"DEL", b"volatile"]),
            request(&[b"EXPIRE", b"volatile", b"0"]),
            request(&[b"INFO"]),
            request(&[b"AUTH", b"wrong"]),
            request(&[b"AUTH", &[b'a'; 64]]),
            request(&[b"AUTH", &[b'a'; 64]]),
            request(&[b"INFO", b"persistence"]),
            request(&[b"CONFIG", b"GET", b"appendonly"]),
            request(&[b"COMMAND"]),
            request(&[b"CONFIG", b"SET", b"appendonly", b"yes"]),
        ]
        .concat();
        client.write_all(&denied).await.unwrap();
        let expected = [
            b"-NOAUTH Authentication required.\r\n".repeat(5),
            b"-WRONGPASS invalid username-password pair\r\n+OK\r\n+OK\r\n".to_vec(),
            b"$30\r\n# Persistence\r\naof_enabled:0\r\n\r\n".to_vec(),
            b"*2\r\n$10\r\nappendonly\r\n$2\r\nno\r\n".to_vec(),
            crate::command::metadata::fixtures::COMMAND_REPLY.to_vec(),
            b"-ERR unsupported command\r\n".to_vec(),
        ]
        .concat();
        let mut response = vec![0; expected.len()];
        client.read_exact(&mut response).await.unwrap();
        assert!(response == expected);
        for authorized in [false, true] {
            let mut peer = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let task = tokio::spawn(handle_connection_with_policy(
                socket,
                ServerConfig::default(),
                db.clone(),
                stop.subscribe(),
                SecurityPolicy::synthetic(),
                tokio::time::Instant::now(),
            ));
            let login = if authorized {
                request(&[b"AUTH", &[b'a'; 64]])
            } else {
                Vec::new()
            };
            peer.write_all(
                &[
                    login,
                    b"*1\r\n$1\r\nx!".to_vec(),
                    request(&[b"SET", b"permanent", b"forbidden"]),
                ]
                .concat(),
            )
            .await
            .unwrap();
            let expected = if authorized {
                b"+OK\r\n-ERR protocol error\r\n".as_slice()
            } else {
                b"-ERR protocol error\r\n".as_slice()
            };
            let mut reply = vec![0; expected.len()];
            peer.read_exact(&mut reply).await.unwrap();
            assert_eq!(reply, expected);
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
            task.await.unwrap();
        }
        assert_eq!(crate::command::EXECUTOR_CALLS.get(), before_calls);
        assert_eq!(clock.reads(), before);
        assert_eq!(db.clock.floor(), floor);
        assert_eq!(accounting.entries, 2);
        assert_eq!(
            accounting.payload_bytes,
            b"permanent".len() + 1 + b"volatile".len() + 1
        );
        assert_eq!(guard.volatile, 1);
        assert_eq!(
            guard.entries[b"volatile".as_slice()]
                .expiration
                .as_ref()
                .unwrap()
                .deadline,
            2000
        );
        assert_eq!(guard.entries[b"permanent".as_slice()].value.as_ref(), b"v");
        assert_eq!(guard.entries[b"volatile".as_slice()].value.as_ref(), b"x");
        assert_eq!(guard.cursor.as_deref(), Some(b"volatile".as_slice()));
        drop(accounting);
        drop(guard);
        // Successful login releases the shared path for ordinary commands.
        client
            .write_all(&request(&[b"GET", b"volatile"]))
            .await
            .unwrap();
        let mut reply = [0; 7];
        client.read_exact(&mut reply).await.unwrap();
        assert!(reply == *b"$1\r\nx\r\n");
        stop.send(true).unwrap();
        handler.await.unwrap();
    })
    .await;
}
