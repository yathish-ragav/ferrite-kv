use super::*;
use crate::{metrics::Field::*, storage::StorageLimits};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const WAIT: Duration = Duration::from_secs(3);
const INFO: &[u8] = b"*2\r\n$4\r\nINFO\r\n$11\r\nReLiAbiLiTy\r\n";
const QUIT: &[u8] = b"*1\r\n$4\r\nQUIT\r\n";

async fn exact(client: &mut BufReader<TcpStream>, bytes: &[u8]) {
    let mut actual = vec![0; bytes.len()];
    client.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, bytes);
}

async fn scrape(client: &mut BufReader<TcpStream>) -> String {
    client.write_all(INFO).await.unwrap();
    let mut line = String::new();
    client.read_line(&mut line).await.unwrap();
    let len: usize = line
        .strip_prefix('$')
        .unwrap()
        .strip_suffix("\r\n")
        .unwrap()
        .parse()
        .unwrap();
    assert!(len <= 8192 - 9);
    let mut body = vec![0; len];
    client.read_exact(&mut body).await.unwrap();
    exact(client, b"\r\n").await;
    String::from_utf8(body).unwrap()
}

fn value<'a>(body: &'a str, name: &str) -> &'a str {
    body.split("\r\n")
        .find_map(|line| {
            let (field, value) = line.split_once(':')?;
            (field == name).then_some(value)
        })
        .unwrap()
}

#[tokio::test]
async fn m7f_bound_selector_authorization_legacy_bytes_and_independence() {
    timeout(WAIT, async {
        let config = ServerConfig { bind_addr: "127.0.0.1:0".parse().unwrap(), ..Default::default() };
        let store = Arc::new(Store::new(StorageLimits { max_entries: 1, max_payload_bytes: 100 }).unwrap());
        let other = Arc::new(Store::new(StorageLimits::default()).unwrap());
        let bound = BoundListener::bind(config.clone(), SecurityPolicy::synthetic()).await.unwrap();
        let second = BoundListener::bind(config, SecurityPolicy::default()).await.unwrap();
        let first_addr = bound.endpoint;
        let second_addr = second.endpoint;
        let (stop, shutdown) = watch::channel(false);
        let first = tokio::spawn(bound.run_memory(store.clone(), shutdown.clone()));
        let second = tokio::spawn(second.run_memory(other.clone(), shutdown));
        let mut client = BufReader::new(TcpStream::connect(first_addr).await.unwrap());
        let mut peer = BufReader::new(TcpStream::connect(second_addr).await.unwrap());
        client.write_all(INFO).await.unwrap();
        exact(&mut client, b"-NOAUTH Authentication required.\r\n").await;
        client.write_all(b"*2\r\n$4\r\nAUTH\r\n$0\r\n\r\n").await.unwrap();
        exact(&mut client, b"-WRONGPASS invalid username-password pair\r\n").await;
        let login = [b"*2\r\n$4\r\nAUTH\r\n$64\r\n".as_slice(), &[b'a';64], b"\r\n"].concat();
        client.write_all(&login).await.unwrap();
        exact(&mut client, b"+OK\r\n").await;
        client.write_all(b"*1\r\n$4\r\nINFO\r\n").await.unwrap();
        exact(&mut client, b"$66\r\n# Server\r\nserver_name:ferrite-kv\r\n\r\n# Persistence\r\naof_enabled:0\r\n\r\n").await;
        client.write_all(b"*3\r\n$4\r\nINFO\r\n$11\r\nreliability\r\n$1\r\nx\r\n").await.unwrap();
        exact(&mut client, b"-ERR wrong number of arguments for INFO\r\n").await;
        client.write_all(b"*2\r\n$4\r\nINFO\r\n$12\r\nreliability*\r\n").await.unwrap();
        exact(&mut client, b"-ERR unsupported command\r\n").await;
        client.write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$15\r\nsecret-sentinel\r\n").await.unwrap();
        exact(&mut client, b"+OK\r\n").await;
        client.write_all(b"*3\r\n$3\r\nSET\r\n$1\r\nx\r\n$1\r\nv\r\n").await.unwrap();
        exact(&mut client, b"-ERR storage entry limit exceeded\r\n").await;
        let body = scrape(&mut client).await;
        for (name, expected) in [("backend", "memory"), ("phase", "serving"), ("frames_decoded_total", "9"), ("responses_written_total", "8"), ("auth_success_total", "1"), ("auth_failure_total", "1"), ("authorization_denied_total", "2"), ("command_errors_total", "2"), ("ordinary_started_total", "2"), ("ordinary_results_total", "2"), ("ordinary_rejected_total", "1"), ("storage_entry_rejected_total", "1"), ("resident_entries", "1"), ("resident_payload_bytes", "16"), ("resident_charge_bytes", "272"), ("queue_pending", "na"), ("connections_accepted_total", "1"), ("connections_active", "1")] {
            assert_eq!(value(&body, name), expected, "{name}");
        }
        assert!(!body.contains("secret-sentinel"));
        assert!(!body.contains(&"a".repeat(64)));
        assert!(!body.contains(&first_addr.to_string()));
        let other_body = scrape(&mut peer).await;
        assert_eq!(value(&other_body, "frames_decoded_total"), "1");
        assert_eq!(value(&other_body, "resident_entries"), "0");
        assert_eq!(value(&other_body, "auth_success_total"), "0");
        // Recoverable formatting failure must leave the same socket usable.
        crate::metrics::FAIL_FORMAT.set(true);
        client.write_all(INFO).await.unwrap();
        exact(&mut client, b"-ERR reliability metrics unavailable\r\n").await;
        assert_eq!(value(&scrape(&mut client).await, "command_errors_total"), "2");
        client.write_all(QUIT).await.unwrap();
        exact(&mut client, b"+OK\r\n").await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        stop.send_replace(true);
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        let m = store.metrics.as_ref().unwrap();
        assert_eq!(m.get(CloseQuitTotal), 1);
        assert_eq!(m.get(ConnectionsClosedTotal), 1);
        assert_eq!(m.get(ConnectionsActive), 0);
        assert_eq!(m.get(Field::Phase), crate::metrics::Phase::Stopped as u64);
        assert_eq!(other.metrics.as_ref().unwrap().get(CloseShutdownTotal), 1);
    }).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn m7f_poll_accept_errors_setup_and_handler_panic() {
    use std::task::Poll;
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let listener = bind(&config).await.unwrap();
    let address = listener.local_addr().unwrap();
    let _client = TcpStream::connect(address).await.unwrap();
    let (stop, shutdown) = watch::channel(false);
    let metrics = Arc::new(Metrics::memory());
    let mut calls = 0;
    let wrong = SocketAddr::from(([127, 0, 0, 2], address.port()));
    let result = accept_loop_observed(
        listener,
        config,
        shutdown,
        wrong,
        (
            Some(|| {
                stop.send_replace(true);
            }),
            Some(metrics.clone()),
        ),
        |listener, cx| {
            calls += 1;
            match calls {
                1 => Poll::Ready(Err(io::Error::new(ErrorKind::Interrupted, "accept result"))),
                2 => {
                    // One real successful registered socket, rejected by the
                    // existing endpoint check before the handler is spawned.
                    let poll = listener.poll_accept(cx);
                    if poll.is_pending() {
                        calls -= 1;
                    }
                    poll
                }
                _ => Poll::Ready(Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "registration result",
                ))),
            }
        },
        |_, _, _, _| async { panic!("mismatched endpoint reached handler") },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(metrics.get(AcceptErrorsTotal), 2);
    assert_eq!(metrics.get(ConnectionsAcceptedTotal), 1);
    assert_eq!(metrics.get(ConnectionsClosedTotal), 1);
    assert_eq!(metrics.get(ConnectionsActive), 0);
    assert_eq!(metrics.get(CloseSetupTotal), 1);
    assert_eq!(metrics.get(HandlerPanicsTotal), 0);

    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        max_connections: 1,
        ..Default::default()
    };
    let listener = bind(&config).await.unwrap();
    let address = listener.local_addr().unwrap();
    let _client = TcpStream::connect(address).await.unwrap();
    let (stop, shutdown) = watch::channel(false);
    let metrics = Arc::new(Metrics::memory());
    let result = accept_loop_observed(
        listener,
        config,
        shutdown,
        address,
        (
            Some(|| {
                stop.send_replace(true);
            }),
            Some(metrics.clone()),
        ),
        TcpListener::poll_accept,
        |_, _, _, lifetime| async move {
            // The guard is owned by the task at the moment of panic.
            assert!(lifetime.metrics().is_some());
            panic!("injected handler panic");
        },
    )
    .await;
    assert!(result.is_err());
    assert_eq!(metrics.get(HandlerPanicsTotal), 1);
    assert_eq!(metrics.get(CloseCancelledTotal), 1);
    assert_eq!(
        metrics.get(ConnectionsAcceptedTotal),
        metrics.get(ConnectionsClosedTotal)
    );
    assert_eq!(metrics.get(ConnectionsActive), 0);
    assert_eq!(metrics.get(ConnectionLimitWaitsTotal), 1);
}
