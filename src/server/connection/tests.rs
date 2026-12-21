use super::*;
use crate::{command::EXECUTOR_CALLS, storage::StorageLimits};
use std::{
    future::Future,
    pin::pin,
    task::{Context, Waker},
    time::Duration,
};
use tokio::{io::duplex, net::TcpListener, time::advance};

const NOAUTH: &[u8] = b"-NOAUTH Authentication required.\r\n";
const OK: &[u8] = b"+OK\r\n";
const WRONG: &[u8] = b"-WRONGPASS invalid username-password pair\r\n";
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const SET: &[u8] = b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n";
const QUIT: &[u8] = b"*1\r\n$4\r\nQUIT\r\n";

fn auth() -> Vec<u8> {
    [
        b"*2\r\n$4\r\nAUTH\r\n$64\r\n".as_slice(),
        &[b'a'; 64],
        b"\r\n",
    ]
    .concat()
}

async fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (server, _) = listener.accept().await.unwrap();
    (client, server)
}

async fn expect(stream: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    timeout(Duration::from_secs(3), stream.read_exact(&mut actual))
        .await
        .unwrap()
        .unwrap();
    assert!(actual == expected, "unexpected security reply");
}

#[tokio::test]
async fn pending_and_connection_commands_never_call_memory_executor() {
    let (mut client, socket) = pair().await;
    let config = ServerConfig::default();
    let store = Arc::new(Store::new(StorageLimits::default()).unwrap());
    let (stop, receiver) = watch::channel(false);
    let policy = SecurityPolicy::synthetic();
    EXECUTOR_CALLS.set(0);
    let handler = tokio::spawn(handle_connection_with_policy(
        socket,
        config,
        store.clone(),
        receiver,
        policy,
        Instant::now(),
    ));
    client
        .write_all(
            &[
                PING,
                SET,
                b"*2\r\n$4\r\nAUTH\r\n$0\r\n\r\n",
                &auth(),
                &auth(),
                QUIT,
            ]
            .concat(),
        )
        .await
        .unwrap();
    expect(&mut client, &[NOAUTH, NOAUTH, WRONG, OK, OK, OK].concat()).await;
    timeout(Duration::from_secs(3), handler)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(EXECUTOR_CALLS.get(), 0);
    assert_eq!(store.dbsize().await, 0);
    drop(stop);
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[tokio::test]
async fn pending_and_local_commands_never_enter_persistent_queue() {
    use crate::persistence::runtime::{QUEUE_CALLS, Queue};
    let (mut client, socket) = pair().await;
    let queue = Queue::new().unwrap();
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig::default();
    QUEUE_CALLS.set(0);
    let handler = handle(
        socket,
        &config,
        Database::Persistent(&queue),
        queue.shutdown(),
        &policy,
        Instant::now(),
    );
    let exchange = async {
        client
            .write_all(
                &[
                    PING,
                    SET,
                    b"*2\r\n$4\r\nAUTH\r\n$0\r\n\r\n",
                    &auth(),
                    &auth(),
                    QUIT,
                ]
                .concat(),
            )
            .await
            .unwrap();
        expect(&mut client, &[NOAUTH, NOAUTH, WRONG, OK, OK, OK].concat()).await;
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
    // A recovering queue would refuse any ordinary invocation, even PING.
    assert_eq!(QUEUE_CALLS.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn deadline_includes_scheduling_and_ready_buffered_login() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig::default();
    for elapsed in [Duration::from_secs(15), Duration::from_secs(16)] {
        let (mut client, socket) = duplex(256);
        let (_stop, receiver) = watch::channel(false);
        let accepted = Instant::now();
        client
            .write_all(&[auth(), SET.to_vec()].concat())
            .await
            .unwrap();
        advance(elapsed).await;
        serve(
            socket,
            &config,
            Database::Memory(&store),
            &receiver,
            Session::new(&policy, accepted),
        )
        .await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(store.dbsize().await, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn login_just_before_deadline_retires_timer_after_success_write() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig::default();
    let (mut client, socket) = duplex(256);
    let (_stop, receiver) = watch::channel(false);
    let accepted = Instant::now();
    advance(Duration::from_secs(15) - Duration::from_millis(1)).await;
    let handler = serve(
        socket,
        &config,
        Database::Memory(&store),
        &receiver,
        Session::new(&policy, accepted),
    );
    let exchange = async {
        client.write_all(&auth()).await.unwrap();
        let mut reply = [0; 5];
        client.read_exact(&mut reply).await.unwrap();
        assert!(reply == OK);
        advance(Duration::from_secs(16)).await;
        client.write_all(&[SET, QUIT].concat()).await.unwrap();
        let mut replies = [0; 10];
        client.read_exact(&mut replies).await.unwrap();
        assert!(replies.as_slice() == [OK, OK].concat());
    };
    timeout(Duration::from_secs(40), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
    assert_eq!(store.get(b"k").await.unwrap().as_ref(), b"v");
}

fn pending(future: std::pin::Pin<&mut impl Future<Output = ()>>) {
    assert!(
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[tokio::test(start_paused = true)]
async fn interrupted_success_write_cannot_dispatch_buffered_mutation() {
    // One byte of write capacity after the input is preloaded: use a scripted
    // stream to deterministically stop the success reply midway.
    use std::{io, pin::Pin, task::Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    struct BlockedWrite {
        input: std::io::Cursor<Vec<u8>>,
        wrote: bool,
    }
    impl AsyncRead for BlockedWrite {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let mut scratch = [0; 256];
            let limit = scratch.len().min(buf.remaining());
            let count = std::io::Read::read(&mut self.input, &mut scratch[..limit])?;
            buf.put_slice(&scratch[..count]);
            Poll::Ready(Ok(()))
        }
    }
    impl AsyncWrite for BlockedWrite {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.wrote {
                Poll::Pending
            } else {
                self.wrote = true;
                Poll::Ready(Ok(1))
            }
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    for (elapsed, write_timeout) in [
        (Duration::from_secs(14), Duration::from_secs(15)),
        (Duration::ZERO, Duration::from_secs(1)),
    ] {
        let store = Store::new(StorageLimits::default()).unwrap();
        let policy = SecurityPolicy::synthetic();
        let config = ServerConfig {
            response_write_timeout: write_timeout,
            ..ServerConfig::default()
        };
        let (_stop, receiver) = watch::channel(false);
        let accepted = Instant::now();
        advance(elapsed).await;
        let stream = BlockedWrite {
            input: std::io::Cursor::new([auth(), SET.to_vec()].concat()),
            wrote: false,
        };
        let mut handler = pin!(serve(
            stream,
            &config,
            Database::Memory(&store),
            &receiver,
            Session::new(&policy, accepted)
        ));
        pending(handler.as_mut());
        advance(Duration::from_secs(1)).await;
        // Tokio timers can require another poll to process the wake.
        timeout(Duration::from_millis(1), handler).await.unwrap();
        assert_eq!(store.dbsize().await, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn trickle_and_denials_do_not_reset_login_timeout() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig::default();
    let (mut client, socket) = duplex(256);
    let (_stop, receiver) = watch::channel(false);
    let accepted = Instant::now();
    let handler = serve(
        socket,
        &config,
        Database::Memory(&store),
        &receiver,
        Session::new(&policy, accepted),
    );
    let exchange = async {
        client.write_all(PING).await.unwrap();
        let mut reply = vec![0; NOAUTH.len()];
        client.read_exact(&mut reply).await.unwrap();
        assert!(reply == NOAUTH);
        advance(Duration::from_secs(10)).await;
        client.write_all(&auth()[..8]).await.unwrap();
        advance(Duration::from_secs(5)).await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    };
    timeout(Duration::from_secs(16), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_or_closed_watch_wins_a_ready_login() {
    for close in [false, true] {
        let (mut client, socket) = pair().await;
        let policy = SecurityPolicy::synthetic();
        let store = Arc::new(Store::new(StorageLimits::default()).unwrap());
        let (stop, receiver) = watch::channel(false);
        client
            .write_all(&[auth(), SET.to_vec()].concat())
            .await
            .unwrap();
        if close {
            drop(stop);
        } else {
            stop.send(true).unwrap();
        }
        handle_connection_with_policy(
            socket,
            ServerConfig::default(),
            store.clone(),
            receiver,
            policy,
            Instant::now(),
        )
        .await;
        // Closing with unread TCP data may produce a reset instead of EOF.
        assert!(matches!(
            timeout(Duration::from_secs(3), client.read(&mut [0]))
                .await
                .unwrap(),
            Ok(0) | Err(_)
        ));
        assert_eq!(store.dbsize().await, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn earlier_idle_and_assembly_deadlines_win_before_login() {
    let policy = SecurityPolicy::synthetic();
    let store = Store::new(StorageLimits::default()).unwrap();
    for partial in [false, true] {
        let config = ServerConfig {
            idle_timeout: Duration::from_secs(1),
            frame_assembly_timeout: Duration::from_secs(1),
            ..ServerConfig::default()
        };
        let (mut client, socket) = duplex(256);
        let (_stop, receiver) = watch::channel(false);
        if partial {
            client.write_all(&auth()[..8]).await.unwrap();
        }
        let mut handler = pin!(serve(
            socket,
            &config,
            Database::Memory(&store),
            &receiver,
            Session::new(&policy, Instant::now())
        ));
        pending(handler.as_mut());
        advance(Duration::from_secs(1)).await;
        timeout(Duration::from_millis(1), handler).await.unwrap();
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn pending_connection_permit_is_reused_after_budget_exhaustion() {
    use crate::server::listener;
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        max_connections: 1,
        ..ServerConfig::default()
    };
    let socket = listener::bind(&config).await.unwrap();
    let address = socket.local_addr().unwrap();
    let (stop, receiver) = watch::channel(false);
    let db = Arc::new(Store::new(StorageLimits::default()).unwrap());
    let policy = SecurityPolicy::synthetic();
    let handler_config = config.clone();
    let handler_receiver = receiver.clone();
    let task = tokio::spawn(listener::run_with_accept_time(
        socket,
        config,
        receiver,
        move |stream, _, accepted| {
            handle_connection_with_policy(
                stream,
                handler_config.clone(),
                db.clone(),
                handler_receiver.clone(),
                policy.clone(),
                accepted,
            )
        },
    ));
    let mut first = TcpStream::connect(address).await.unwrap();
    first.write_all(&PING.repeat(8)).await.unwrap();
    expect(&mut first, &NOAUTH.repeat(8)).await;
    assert_eq!(
        timeout(Duration::from_secs(3), first.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    let mut next = TcpStream::connect(address).await.unwrap();
    next.write_all(&auth()).await.unwrap();
    expect(&mut next, OK).await;
    next.write_all(QUIT).await.unwrap();
    expect(&mut next, OK).await;
    assert_eq!(
        timeout(Duration::from_secs(3), next.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    let mut pending = TcpStream::connect(address).await.unwrap();
    pending.write_all(PING).await.unwrap();
    expect(&mut pending, NOAUTH).await;
    pending.write_all(&auth()[..8]).await.unwrap();
    stop.send(true).unwrap();
    timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(3), pending.read(&mut [0]))
            .await
            .unwrap(),
        Ok(0) | Err(_)
    ));
}

#[tokio::test]
async fn fragmented_metadata_waits_for_complete_frame_and_preserves_order() {
    let request = b"*3\r\n$6\r\nCONFIG\r\n$3\r\nGET\r\n$10\r\nappendonly\r\n";
    let expected = b"*2\r\n$10\r\nappendonly\r\n$2\r\nno\r\n";
    let store = Store::new(StorageLimits::default()).unwrap();
    let config = ServerConfig::default();
    let policy = SecurityPolicy::synthetic();
    for split in 1..request.len() {
        let (mut client, socket) = pair().await;
        let (_stop, receiver) = watch::channel(false);
        client
            .write_all(&[auth(), request[..split].to_vec()].concat())
            .await
            .unwrap();
        // Ensure the prefix is already in the receiving socket before
        // polling the handler, and withhold the suffix until it suspends.
        let mut peek = vec![0; auth().len() + split];
        timeout(Duration::from_secs(3), async {
            while socket.peek(&mut peek).await.unwrap() < peek.len() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut handler = pin!(handle(
            socket,
            &config,
            Database::Memory(&store),
            receiver,
            &policy,
            Instant::now()
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(handler.as_mut().poll(&mut cx).is_pending());
        // Read the AUTH reply, then release the rest of CONFIG and QUIT.
        tokio::select! {
            biased;
            _ = &mut handler => panic!("handler exited before metadata suffix"),
            _ = expect(&mut client, OK) => {}
        }
        client
            .write_all(&[&request[split..], QUIT].concat())
            .await
            .unwrap();
        let exchange = async {
            expect(&mut client, &[expected.as_slice(), OK].concat()).await;
            assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        };
        timeout(Duration::from_secs(3), async {
            tokio::join!(handler, exchange)
        })
        .await
        .unwrap();
    }
}

#[test]
fn legacy_handlers_reject_external_and_failed_local_endpoint_lookups() {
    for local in ["127.0.0.1:6379", "[::1]:6379"] {
        assert!(loopback_endpoint(Ok(local.parse().unwrap())));
    }
    for local in [
        "10.0.0.1:6379",
        "[fc00::1]:6379",
        "0.0.0.0:6379",
        "[::ffff:127.0.0.1]:6379",
    ] {
        assert!(!loopback_endpoint(Ok(local.parse().unwrap())));
    }
    assert!(!loopback_endpoint(Err(std::io::Error::other("fixture"))));
}

#[tokio::test]
async fn bound_handler_rejects_mismatched_stream_before_authentication() {
    let (mut client, socket) = pair().await;
    let config = ServerConfig::default();
    let store = Store::new(StorageLimits::default()).unwrap();
    let (_stop, shutdown) = watch::channel(false);
    let endpoint =
        std::net::SocketAddr::from(([127, 0, 0, 2], socket.local_addr().unwrap().port()));
    timeout(
        Duration::from_secs(3),
        handle_bound(
            socket,
            &config,
            Database::Memory(&store),
            shutdown,
            &SecurityPolicy::synthetic(),
            Instant::now(),
            endpoint,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), client.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(store.dbsize().await, 0);
}

#[tokio::test(start_paused = true)]
async fn login_retires_auth_timer_but_coalesced_partial_frame_has_absolute_deadline() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let policy = SecurityPolicy::synthetic();
    let config = ServerConfig {
        frame_assembly_timeout: Duration::from_secs(2),
        ..ServerConfig::default()
    };
    let (mut client, socket) = duplex(256);
    let (_stop, receiver) = watch::channel(false);
    let accepted = Instant::now();
    advance(Duration::from_secs(14)).await;
    let mut handler = pin!(serve(
        socket,
        &config,
        Database::Memory(&store),
        &receiver,
        Session::new(&policy, accepted),
    ));
    let split = SET.len() - 2;
    client
        .write_all(&[auth().as_slice(), &SET[..split]].concat())
        .await
        .unwrap();
    pending(handler.as_mut());
    let mut reply = [0; 5];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, OK);
    // The original authentication deadline passes, but the authorized
    // frame remains pending until its own absolute assembly deadline.
    advance(Duration::from_millis(1500)).await;
    client.write_all(&SET[split..split + 1]).await.unwrap();
    pending(handler.as_mut());
    assert_eq!(store.dbsize().await, 0);
    advance(Duration::from_millis(500)).await;
    client.write_all(&SET[split + 1..]).await.unwrap();
    timeout(Duration::from_millis(1), handler).await.unwrap();
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    assert_eq!(store.dbsize().await, 0);
}

#[tokio::test(start_paused = true)]
async fn m7f_transport_close_reasons_and_partial_write() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let metrics = store.metrics.as_ref().unwrap();
    let open = SecurityPolicy::default();
    let required = SecurityPolicy::synthetic();
    let config = ServerConfig {
        idle_timeout: Duration::from_secs(1),
        frame_assembly_timeout: Duration::from_secs(1),
        response_write_timeout: Duration::from_secs(1),
        ..Default::default()
    };
    for (bytes, reason, policy) in [
        (&b""[..], CloseIdleTimeoutTotal, &open),
        (&PING[..PING.len() - 1], CloseFrameTimeoutTotal, &open),
        (b"*x\r\n".as_slice(), CloseProtocolTotal, &open),
        (QUIT, CloseWriteTimeoutTotal, &open),
    ] {
        // A one-byte response buffer forces a partial write on terminal
        // QUIT. Protocol errors use enough capacity to finish their reply.
        let capacity = if reason == CloseWriteTimeoutTotal {
            1
        } else {
            256
        };
        let (mut client, socket) = duplex(capacity);
        let (_stop, shutdown) = watch::channel(false);
        let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
        let mut handler = pin!(serve_observed(
            socket,
            &config,
            Database::Memory(&store),
            &shutdown,
            Session::new(policy, Instant::now()),
            Some(&lifetime)
        ));
        if !bytes.is_empty() {
            // The full QUIT request cannot fit in the one-byte duplex buffer
            // unless the reader is concurrently polled.
            let sender = async {
                client.write_all(bytes).await.unwrap();
                std::future::pending::<()>().await;
            };
            tokio::pin!(sender);
            let result = tokio::select! { reason = &mut handler => reason, () = &mut sender => unreachable!() };
            assert_eq!(result, reason);
        } else {
            assert_eq!(handler.await, reason);
        }
        lifetime.reason(reason);
    }
    let (mut client, socket) = duplex(256);
    let (_stop, shutdown) = watch::channel(false);
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    let accepted = Instant::now() - Duration::from_secs(14);
    // Pending login deadline and idle deadline tie; login must win.
    let reason = serve_observed(
        socket,
        &config,
        Database::Memory(&store),
        &shutdown,
        Session::new(&required, accepted),
        Some(&lifetime),
    )
    .await;
    assert_eq!(reason, CloseLoginTimeoutTotal);
    lifetime.reason(reason);
    drop(lifetime);
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    let (mut client, socket) = duplex(256);
    client.write_all(&PING[..PING.len() - 1]).await.unwrap();
    drop(client);
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    let reason = serve_observed(
        socket,
        &config,
        Database::Memory(&store),
        &shutdown,
        Session::new(&open, Instant::now()),
        Some(&lifetime),
    )
    .await;
    assert_eq!(reason, CloseEofTotal);
    lifetime.reason(reason);
    drop(lifetime);
    assert_eq!(metrics.get(CloseIdleTimeoutTotal), 1);
    assert_eq!(metrics.get(CloseFrameTimeoutTotal), 1);
    assert_eq!(metrics.get(CloseProtocolTotal), 1);
    assert_eq!(metrics.get(CloseWriteTimeoutTotal), 1);
    assert_eq!(metrics.get(CloseLoginTimeoutTotal), 1);
    assert_eq!(metrics.get(CloseEofTotal), 1);
    assert_eq!(metrics.get(ProtocolErrorsTotal), 1);
    assert_eq!(metrics.get(FramesDecodedTotal), 1);
    assert_eq!(metrics.get(ResponsesWrittenTotal), 1);
    assert_eq!(
        metrics.get(ConnectionsAcceptedTotal),
        metrics.get(ConnectionsClosedTotal)
    );
}

#[tokio::test]
async fn m7f_unpolled_cancellation_and_shutdown_win_without_mutation() {
    let store = Arc::new(Store::new(StorageLimits::default()).unwrap());
    let metrics = store.metrics.as_ref().unwrap();
    let (mut client, socket) = pair().await;
    let (stop, shutdown) = watch::channel(false);
    let config = ServerConfig::default();
    let policy = SecurityPolicy::default();
    let endpoint = socket.local_addr().unwrap();
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    let handler = handle_bound_observed(
        socket,
        &config,
        Database::Memory(&store),
        shutdown,
        &policy,
        Instant::now(),
        (endpoint, &lifetime),
    );
    // An observed watch cutoff must win even with a ready buffered SET.
    client.write_all(SET).await.unwrap();
    stop.send_replace(true);
    timeout(Duration::from_secs(3), handler).await.unwrap();
    drop(lifetime);
    assert_eq!(metrics.get(CloseShutdownTotal), 1);
    assert_eq!(metrics.get(FramesDecodedTotal), 0);
    assert_eq!(metrics.get(OrdinaryStartedTotal), 0);
    assert_eq!(store.dbsize().await, 0);
    assert_eq!(metrics.get(ConnectionsClosedTotal), 1);
    // Dropping an unpolled accepted handler also releases the lifetime.
    let (_client, socket) = pair().await;
    let (_stop, shutdown) = watch::channel(false);
    let endpoint = socket.local_addr().unwrap();
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    drop(handle_bound_observed(
        socket,
        &config,
        Database::Memory(&store),
        shutdown,
        &policy,
        Instant::now(),
        (endpoint, &lifetime),
    ));
    drop(lifetime);
    assert_eq!(metrics.get(CloseCancelledTotal), 1);
    assert_eq!(metrics.get(ConnectionsActive), 0);
    assert_eq!(metrics.get(ConnectionsAcceptedTotal), 2);
    assert_eq!(metrics.get(ConnectionsClosedTotal), 2);
}

#[tokio::test(start_paused = true)]
async fn m7f_slow_and_disconnected_scrapes_use_existing_write_outcomes() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let metrics = store.metrics.as_ref().unwrap();
    let config = ServerConfig {
        response_write_timeout: Duration::from_secs(1),
        ..Default::default()
    };
    let policy = SecurityPolicy::default();
    let (_stop, shutdown) = watch::channel(false);
    let info = b"*2\r\n$4\r\nINFO\r\n$11\r\nreliability\r\n";
    for disconnect in [false, true] {
        let (mut client, socket) = duplex(1);
        let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
        let handler = serve_observed(
            socket,
            &config,
            Database::Memory(&store),
            &shutdown,
            Session::new(&policy, Instant::now()),
            Some(&lifetime),
        );
        let exchange = async {
            client.write_all(info).await.unwrap();
            // The first byte demonstrates the snapshot already reached the
            // writer. Keep the remaining write blocked or disconnect here.
            assert_eq!(client.read_u8().await.unwrap(), b'$');
            if disconnect {
                drop(client);
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(handler, exchange);
        let reason = tokio::select! {
            reason = &mut handler => reason,
            () = &mut exchange => handler.await,
        };
        let expected = if disconnect {
            CloseIoErrorTotal
        } else {
            CloseWriteTimeoutTotal
        };
        assert_eq!(reason, expected);
        lifetime.reason(reason);
    }
    assert_eq!(metrics.get(FramesDecodedTotal), 2);
    assert_eq!(metrics.get(ResponsesWrittenTotal), 0);
    assert_eq!(metrics.get(OrdinaryStartedTotal), 0);
    assert_eq!(metrics.get(CloseIoErrorTotal), 1);
    assert_eq!(metrics.get(CloseWriteTimeoutTotal), 1);
    assert_eq!(metrics.get(ResidentEntries), 0);
}

#[tokio::test]
async fn m7f_auth_budget_and_encode_close_are_distinct() {
    let store = Store::new(StorageLimits::default()).unwrap();
    let metrics = store.metrics.as_ref().unwrap();
    let config = ServerConfig::default();
    let (_stop, shutdown) = watch::channel(false);
    let required = SecurityPolicy::synthetic();
    let open = SecurityPolicy::default();
    let (mut client, socket) = pair().await;
    let endpoint = socket.local_addr().unwrap();
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    let handler = handle_bound_observed(
        socket,
        &config,
        Database::Memory(&store),
        shutdown.clone(),
        &required,
        Instant::now(),
        (endpoint, &lifetime),
    );
    let exchange = async {
        client
            .write_all(
                &[
                    auth(),
                    auth(),
                    b"*2\r\n$4\r\nAUTH\r\n$0\r\n\r\n".to_vec(),
                    SET.to_vec(),
                ]
                .concat(),
            )
            .await
            .unwrap();
        expect(&mut client, &[OK, OK, WRONG].concat()).await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
    drop(lifetime);
    assert_eq!(metrics.get(AuthSuccessTotal), 1);
    assert_eq!(metrics.get(AuthFailureTotal), 1);
    assert_eq!(metrics.get(AuthorizationDeniedTotal), 1);
    assert_eq!(metrics.get(CloseAuthBudgetTotal), 1);
    assert_eq!(metrics.get(FramesDecodedTotal), 3);
    assert_eq!(metrics.get(OrdinaryStartedTotal), 0);
    assert_eq!(metrics.get(ResponsesWrittenTotal), 3);
    // The public Store API permits a value larger than the transport encoder.
    store.set(b"k", &vec![0; 2 * 1024 * 1024]).await.unwrap();
    let (mut client, socket) = pair().await;
    let endpoint = socket.local_addr().unwrap();
    let lifetime = ConnectionLifetime::new(Some(metrics.clone()));
    let handler = handle_bound_observed(
        socket,
        &config,
        Database::Memory(&store),
        shutdown,
        &open,
        Instant::now(),
        (endpoint, &lifetime),
    );
    let exchange = async {
        client.write_all(b"*1\r\n$4\r\nAUTH\r\n*2\r\n$4\r\nAUTH\r\n$1\r\nx\r\n*2\r\n$3\r\nGET\r\n$1\r\nk\r\n").await.unwrap();
        expect(&mut client, b"-ERR wrong number of arguments for AUTH\r\n").await;
        expect(&mut client, b"-ERR AUTH called without a password set\r\n").await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
    drop(lifetime);
    assert_eq!(metrics.get(AuthSuccessTotal), 1);
    assert_eq!(metrics.get(AuthFailureTotal), 2);
    assert_eq!(metrics.get(AuthorizationDeniedTotal), 2);
    assert_eq!(metrics.get(CloseEncodeTotal), 1);
    assert_eq!(metrics.get(OrdinaryStartedTotal), 1);
    assert_eq!(metrics.get(OrdinaryResultsTotal), 1);
    assert_eq!(metrics.get(ResponsesWrittenTotal), 5);
    assert_eq!(metrics.get(ConnectionsClosedTotal), 2);
}

#[tokio::test]
async fn m7f_legacy_generic_handler_keeps_reliability_selector_unsupported() {
    let (mut client, socket) = pair().await;
    let store = Arc::new(Store::new(StorageLimits::default()).unwrap());
    let (_stop, shutdown) = watch::channel(false);
    let handler = handle_connection(socket, ServerConfig::default(), store, shutdown);
    let exchange = async {
        client
            .write_all(b"*2\r\n$4\r\nINFO\r\n$11\r\nreliability\r\n*1\r\n$4\r\nQUIT\r\n")
            .await
            .unwrap();
        expect(&mut client, b"-ERR unsupported command\r\n+OK\r\n").await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    };
    timeout(Duration::from_secs(3), async {
        tokio::join!(handler, exchange)
    })
    .await
    .unwrap();
}
