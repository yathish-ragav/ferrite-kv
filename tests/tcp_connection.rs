use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ferrite_kv::config::{ConfigError, ServerConfig};
use ferrite_kv::error::FerriteError;
use ferrite_kv::protocol::{DecoderLimits, EncoderLimits};
use ferrite_kv::server::{connection::handle_connection, listener};
use ferrite_kv::storage::{ShardCount, StorageError, StorageLimits, Store};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(3);
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const PROTOCOL_ERROR: &[u8] = b"-ERR protocol error\r\n";

struct Connection {
    client: TcpStream,
    task: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
}

impl Connection {
    async fn open(config: ServerConfig) -> Self {
        let listener = within(TcpListener::bind("127.0.0.1:0")).await.unwrap();
        let client = within(TcpStream::connect(listener.local_addr().unwrap()))
            .await
            .unwrap();
        let (shutdown, receiver) = watch::channel(false);
        Self::start(listener, client, config, shutdown, receiver).await
    }

    async fn start(
        listener: TcpListener,
        client: TcpStream,
        config: ServerConfig,
        shutdown: watch::Sender<bool>,
        receiver: watch::Receiver<bool>,
    ) -> Self {
        let (server, _) = within(listener.accept()).await.unwrap();
        let store = Arc::new(
            Store::with_shard_count(config.storage_limits, config.storage_shards).unwrap(),
        );
        let task = tokio::spawn(handle_connection(server, config, store, receiver));
        Self {
            client,
            task,
            shutdown,
        }
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    timeout(WAIT, future).await.expect("TCP test timed out")
}

async fn expect_bytes(stream: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    within(stream.read_exact(&mut actual)).await.unwrap();
    assert_eq!(actual, expected);
}

async fn expect_eof(stream: &mut TcpStream) {
    assert_eq!(within(stream.read(&mut [0])).await.unwrap(), 0);
}

fn request(args: &[&[u8]]) -> Vec<u8> {
    let mut wire = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        wire.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        wire.extend_from_slice(arg);
        wire.extend_from_slice(b"\r\n");
    }
    wire
}

#[tokio::test]
async fn ping_returns_pong() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    within(conn.client.write_all(PING)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
}

#[tokio::test]
async fn ping_and_echo_preserve_binary_bytes_and_ignore_command_case() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let payload = b"\0\xff\r\n*0\r\n";
    for command in [b"pInG", b"eChO"] {
        within(conn.client.write_all(&request(&[command, payload])))
            .await
            .unwrap();
        expect_bytes(&mut conn.client, b"$8\r\n\0\xff\r\n*0\r\n\r\n").await;
    }
}

#[tokio::test]
async fn command_errors_are_static_and_allow_subsequent_requests() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let cases: [(Vec<u8>, &[u8]); 5] = [
        (
            request(&[b"PING", b"a", b"b"]),
            b"-ERR wrong number of arguments for PING\r\n",
        ),
        (
            request(&[b"ECHO"]),
            b"-ERR wrong number of arguments for ECHO\r\n",
        ),
        (
            request(&[b"ECHO", b"a", b"b"]),
            b"-ERR wrong number of arguments for ECHO\r\n",
        ),
        (request(&[]), b"-ERR empty request\r\n"),
        (
            request(&[b"unknown\r\n+injected\xff"]),
            b"-ERR unsupported command\r\n",
        ),
    ];
    for (wire, error) in cases {
        within(conn.client.write_all(&wire)).await.unwrap();
        expect_bytes(&mut conn.client, error).await;
    }
    within(conn.client.write_all(PING)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
}

#[tokio::test]
async fn fragmented_request_waits_for_its_final_terminator() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    within(conn.client.write_all(b"*2\r\n$4\r\nECHO\r\n$3\r\na"))
        .await
        .unwrap();
    within(conn.client.write_all(b"\0\xff\r")).await.unwrap();
    assert!(
        timeout(Duration::from_millis(50), conn.client.readable())
            .await
            .is_err(),
        "the handler responded before receiving the complete frame"
    );
    within(conn.client.write_all(b"\n")).await.unwrap();
    expect_bytes(&mut conn.client, b"$3\r\na\0\xff\r\n").await;
}

#[tokio::test]
async fn pipelined_responses_stay_in_order() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut pipeline = PING.to_vec();
    pipeline.extend(request(&[b"ECHO", b"first"]));
    pipeline.extend(request(&[b"PING", b"second"]));
    pipeline.extend(request(&[b"ECHO", b""]));
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(
        &mut conn.client,
        b"+PONG\r\n$5\r\nfirst\r\n$6\r\nsecond\r\n$0\r\n\r\n",
    )
    .await;
}

#[tokio::test]
async fn completes_a_partial_pipelined_request_after_the_first_response() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut pipeline = PING.to_vec();
    pipeline.extend_from_slice(b"*2\r\n$4\r\nECHO\r\n$3\r\na");
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
    within(conn.client.write_all(b"bc\r\n")).await.unwrap();
    expect_bytes(&mut conn.client, b"$3\r\nabc\r\n").await;
}

fn max_sized_frame() -> Vec<u8> {
    let limits = DecoderLimits::default();
    let first = vec![b'a'; limits.max_bulk_bytes];
    // The array header is four bytes. Each seven-digit bulk header plus
    // its payload terminator uses twelve bytes.
    let second = vec![b'b'; limits.max_frame_bytes - limits.max_bulk_bytes - 28];
    let frame = request(&[&first, &second]);
    assert_eq!(frame.len(), limits.max_frame_bytes);
    frame
}

#[tokio::test]
async fn accepts_a_maximum_sized_frame_followed_by_a_pipelined_request() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut pipeline = max_sized_frame();
    pipeline.extend_from_slice(PING);
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(&mut conn.client, b"-ERR unsupported command\r\n+PONG\r\n").await;
}

#[tokio::test]
async fn rejects_an_incomplete_frame_that_fills_the_input_limit() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut frame = max_sized_frame();
    frame[1] = b'3';
    within(conn.client.write_all(&frame)).await.unwrap();
    expect_bytes(&mut conn.client, PROTOCOL_ERROR).await;
    expect_eof(&mut conn.client).await;
}

#[tokio::test]
async fn rejects_malformed_protocol_and_closes_without_resynchronizing() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut pipeline = b"*1\r\n$4\r\nPING!\n".to_vec();
    pipeline.extend_from_slice(PING);
    within(conn.client.write_all(&pipeline)).await.unwrap();
    within(conn.client.shutdown()).await.unwrap();

    expect_bytes(&mut conn.client, PROTOCOL_ERROR).await;
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn idle_timeout_closes_a_connection_waiting_for_its_first_byte() {
    let mut conn = Connection::open(ServerConfig {
        idle_timeout: Duration::from_millis(100),
        ..ServerConfig::default()
    })
    .await;
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn frame_assembly_deadline_does_not_reset_as_more_bytes_arrive() {
    let mut conn = Connection::open(ServerConfig {
        frame_assembly_timeout: Duration::from_millis(400),
        ..ServerConfig::default()
    })
    .await;
    let mut pipeline = PING.to_vec();
    pipeline.extend_from_slice(b"*2\r\n$4\r\nECHO\r\n$4096\r\n");
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;

    let (mut reader, mut writer) = conn.client.split();
    let mut trailing = [0];
    within(async {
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
    .await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn disconnect_during_an_incomplete_request_releases_the_handler() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let mut pipeline = PING.to_vec();
    pipeline.extend_from_slice(b"*2\r\n$4\r\nECHO\r\n$3\r\na");
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
    drop(conn.client);
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn shutdown_interrupts_a_pending_read() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    within(conn.client.write_all(PING)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
    conn.shutdown.send(true).unwrap();
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn closing_the_shutdown_channel_interrupts_a_pending_read() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    within(conn.client.write_all(PING)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;
    drop(conn.shutdown);
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn handles_shutdown_signalled_before_the_handler_starts() {
    let listener = within(TcpListener::bind("127.0.0.1:0")).await.unwrap();
    let client = within(TcpStream::connect(listener.local_addr().unwrap()))
        .await
        .unwrap();
    let (shutdown, receiver) = watch::channel(true);
    let mut conn = Connection::start(
        listener,
        client,
        ServerConfig::default(),
        shutdown,
        receiver,
    )
    .await;
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

async fn backpressured_response(config: ServerConfig) -> (Connection, usize) {
    // Set the listener's inherited send buffer and the client's receive buffer
    // before the handshake. A 1 MiB reply cannot fit while the client stops
    // reading, even when the OS rounds up the requested socket buffer sizes.
    let server_socket = TcpSocket::new_v4().unwrap();
    server_socket.set_send_buffer_size(4096).unwrap();
    server_socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = server_socket.listen(1).unwrap();
    let client_socket = TcpSocket::new_v4().unwrap();
    client_socket.set_recv_buffer_size(4096).unwrap();
    let client = within(client_socket.connect(listener.local_addr().unwrap()))
        .await
        .unwrap();

    let (shutdown, receiver) = watch::channel(false);
    let mut conn = Connection::start(listener, client, config, shutdown, receiver).await;
    let payload = vec![b'x'; DecoderLimits::default().max_bulk_bytes];
    within(conn.client.write_all(&request(&[b"ECHO", &payload])))
        .await
        .unwrap();

    let header = format!("${}\r\n", payload.len());
    expect_bytes(&mut conn.client, header.as_bytes()).await;
    (conn, payload.len() + 2)
}

async fn expect_truncated_response(client: TcpStream, remaining: usize) {
    let mut received = Vec::new();
    within(client.take(remaining as u64).read_to_end(&mut received))
        .await
        .unwrap();
    assert!(
        received.len() < remaining,
        "the complete response fit in TCP buffers"
    );
    assert!(received.iter().all(|&byte| byte == b'x'));
}

#[tokio::test]
async fn response_write_deadline_closes_a_backpressured_connection() {
    let (mut conn, remaining) = backpressured_response(ServerConfig {
        response_write_timeout: Duration::from_millis(300),
        ..ServerConfig::default()
    })
    .await;
    assert!(
        timeout(Duration::from_millis(50), &mut conn.task)
            .await
            .is_err(),
        "handler exited before the response write deadline"
    );
    within(conn.task).await.unwrap();
    expect_truncated_response(conn.client, remaining).await;
}

#[tokio::test]
async fn shutdown_interrupts_a_partial_response_write() {
    let (conn, remaining) = backpressured_response(ServerConfig::default()).await;
    conn.shutdown.send(true).unwrap();
    within(conn.task).await.unwrap();
    expect_truncated_response(conn.client, remaining).await;
}

async fn start_server(
    config: ServerConfig,
) -> (
    std::net::SocketAddr,
    watch::Sender<bool>,
    JoinHandle<Result<(), FerriteError>>,
) {
    let socket = within(listener::bind(&config)).await.unwrap();
    let address = socket.local_addr().unwrap();
    let (shutdown, receiver) = watch::channel(false);
    let listener_receiver = receiver.clone();
    let store =
        Arc::new(Store::with_shard_count(config.storage_limits, config.storage_shards).unwrap());
    let handler_config = config.clone();
    let server = tokio::spawn(listener::run(
        socket,
        config,
        listener_receiver,
        move |stream, _| {
            handle_connection(
                stream,
                handler_config.clone(),
                Arc::clone(&store),
                receiver.clone(),
            )
        },
    ));

    (address, shutdown, server)
}

#[tokio::test]
async fn listener_can_serve_multiple_clients_with_the_connection_handler() {
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    let (address, shutdown, server) = start_server(config).await;

    let mut first = within(TcpStream::connect(address)).await.unwrap();
    let mut partial = PING.to_vec();
    partial.extend_from_slice(&PING[..PING.len() - 1]);
    within(first.write_all(&partial)).await.unwrap();
    expect_bytes(&mut first, PONG).await;

    let ping_pipeline = || async {
        let mut client = within(TcpStream::connect(address)).await.unwrap();
        within(client.write_all(&PING.repeat(128))).await.unwrap();
        expect_bytes(&mut client, &PONG.repeat(128)).await;
    };
    tokio::join!(ping_pipeline(), ping_pipeline());
    within(first.write_all(b"\n")).await.unwrap();
    expect_bytes(&mut first, PONG).await;

    shutdown.send(true).unwrap();
    within(server).await.unwrap().unwrap();
    expect_eof(&mut first).await;
}

async fn command(stream: &mut TcpStream, args: &[&[u8]], expected: &[u8]) {
    within(stream.write_all(&request(args))).await.unwrap();
    expect_bytes(stream, expected).await;
}

#[tokio::test]
async fn mixed_pipeline_preserves_binary_keys_order_and_duplicate_counts() {
    for storage_shards in [
        ShardCount::default(),
        ShardCount::new(1).unwrap(),
        ShardCount::new(64).unwrap(),
    ] {
        check_mixed_pipeline(ServerConfig {
            storage_shards,
            ..ServerConfig::default()
        })
        .await;
    }
}

async fn check_mixed_pipeline(config: ServerConfig) {
    let mut conn = Connection::open(config).await;
    let key = b"K\x00\xff";
    let pipeline = [
        request(&[b"sEt", key, b"\xff\r\n\0"]),
        request(&[b"gEt", key]),
        request(&[b"GET", b"k\x00\xff"]),
        request(&[b"SET", b"", b""]),
        request(&[b"GET", b""]),
        request(&[b"DBSIZE"]),
        request(&[b"EXISTS", key, key, b"missing", b""]),
        request(&[b"DEL", key, key, b"missing"]),
        request(&[b"GET", key]),
        request(&[b"DBSIZE"]),
        // EOF discards only the incomplete tail.
        b"*2\r\n$3\r\nGET\r\n$1\r\n".to_vec(),
    ]
    .concat();
    within(conn.client.write_all(&pipeline)).await.unwrap();
    within(conn.client.shutdown()).await.unwrap();
    expect_bytes(
        &mut conn.client,
        b"+OK\r\n$4\r\n\xff\r\n\0\r\n$-1\r\n+OK\r\n$0\r\n\r\n:2\r\n:3\r\n:1\r\n$-1\r\n:1\r\n",
    )
    .await;
    expect_eof(&mut conn.client).await;
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn fragmented_set_and_recoverable_errors_preserve_pipeline_state() {
    let mut conn = Connection::open(ServerConfig {
        storage_limits: StorageLimits {
            max_entries: 1,
            max_payload_bytes: 3,
        },
        ..ServerConfig::default()
    })
    .await;
    let mut first = PING.to_vec();
    let mut set = request(&[b"SET", b"k", b"\0\xff"]);
    assert_eq!(set.pop(), Some(b'\n'));
    first.extend(set);
    within(conn.client.write_all(&first)).await.unwrap();
    expect_bytes(&mut conn.client, PONG).await;

    let pipeline = [
        vec![b'\n'],
        request(&[b"SET", b"x", b""]),
        request(&[b"DBSIZE"]),
        request(&[b"SET", b"k", b"abc"]),
        request(&[b"GET", b"k"]),
        request(&[b"SET", b"k", b"v", b"NX"]),
        request(&[b"GET", b"k"]),
        request(&[b"DEL"]),
        request(&[b"EXISTS", b"k"]),
        request(&[b"CONFIG"]),
        request(&[b"SET", b"k", b"v"]),
        request(&[b"GET", b"k"]),
    ]
    .concat();
    within(conn.client.write_all(&pipeline)).await.unwrap();
    expect_bytes(
        &mut conn.client,
        b"+OK\r\n\
        -ERR storage entry limit exceeded\r\n:1\r\n\
        -ERR storage payload limit exceeded\r\n$2\r\n\0\xff\r\n\
        -ERR unsupported SET options\r\n$2\r\n\0\xff\r\n\
        -ERR wrong number of arguments for DEL\r\n:1\r\n\
        -ERR unsupported command\r\n+OK\r\n$1\r\nv\r\n",
    )
    .await;
    conn.shutdown.send(true).unwrap();
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn maximum_network_bulk_fits_ping_echo_and_get_with_framing() {
    let mut conn = Connection::open(ServerConfig::default()).await;
    let value = vec![0xff; DecoderLimits::default().max_bulk_bytes];
    let mut expected = format!("${}\r\n", value.len()).into_bytes();
    expected.extend_from_slice(&value);
    expected.extend_from_slice(b"\r\n");
    assert!(expected.len() <= EncoderLimits::default().max_response_bytes);
    command(&mut conn.client, &[b"PING", &value], &expected).await;
    command(&mut conn.client, &[b"ECHO", &value], &expected).await;
    command(&mut conn.client, &[b"SET", b"k", &value], b"+OK\r\n").await;
    command(&mut conn.client, &[b"GET", b"k"], &expected).await;
    conn.shutdown.send(true).unwrap();
    within(conn.task).await.unwrap();
}

#[tokio::test]
async fn unencodable_external_value_closes_without_partial_reply_or_later_mutation() {
    let config = ServerConfig::default();
    let store =
        Arc::new(Store::with_shard_count(config.storage_limits, config.storage_shards).unwrap());
    let value = vec![0xff; EncoderLimits::default().max_response_bytes];
    within(store.set(b"k", &value)).await.unwrap();
    let listener = within(TcpListener::bind("127.0.0.1:0")).await.unwrap();
    let mut client = within(TcpStream::connect(listener.local_addr().unwrap()))
        .await
        .unwrap();
    let (stream, _) = within(listener.accept()).await.unwrap();
    let (_shutdown, receiver) = watch::channel(false);
    let pipeline = [request(&[b"GET", b"k"]), request(&[b"DEL", b"k"])].concat();
    within(client.write_all(&pipeline)).await.unwrap();
    within(handle_connection(
        stream,
        config,
        Arc::clone(&store),
        receiver,
    ))
    .await;
    expect_eof(&mut client).await;
    assert_eq!(within(store.get(b"k")).await.unwrap().as_ref(), value);
}

#[tokio::test]
async fn invalid_storage_limits_fail_before_bind() {
    for (max_entries, max_payload_bytes) in [(0, 1), (1, 0)] {
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            storage_limits: StorageLimits {
                max_entries,
                max_payload_bytes,
            },
            ..ServerConfig::default()
        };
        assert!(matches!(
            within(listener::bind(&config)).await,
            Err(FerriteError::Configuration(ConfigError::Storage(
                StorageError::InvalidLimits
            )))
        ));
    }
}

#[tokio::test]
async fn reconnect_reuses_the_only_permit_and_servers_remain_isolated() {
    let config = ServerConfig {
        max_connections: 1,
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    let (address, shutdown, server) = start_server(config.clone()).await;
    let (other_address, other_shutdown, other_server) = start_server(config).await;
    let mut writer = within(TcpStream::connect(address)).await.unwrap();
    command(&mut writer, &[b"SET", b"k", b"v"], b"+OK\r\n").await;
    drop(writer);
    let mut reader = within(TcpStream::connect(address)).await.unwrap();
    command(&mut reader, &[b"GET", b"k"], b"$1\r\nv\r\n").await;
    let mut other = within(TcpStream::connect(other_address)).await.unwrap();
    command(&mut other, &[b"GET", b"k"], b"$-1\r\n").await;
    shutdown.send(true).unwrap();
    other_shutdown.send(true).unwrap();
    within(server).await.unwrap().unwrap();
    within(other_server).await.unwrap().unwrap();
    expect_eof(&mut reader).await;
    expect_eof(&mut other).await;
}

mod concurrency {
    use super::*;

    async fn with_clients(limits: StorageLimits, test: impl AsyncFnOnce([TcpStream; 3])) {
        let (address, shutdown, server) = start_server(ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            storage_limits: limits,
            ..ServerConfig::default()
        })
        .await;
        let result = timeout(WAIT, async {
            let mut streams = [
                TcpStream::connect(address).await.unwrap(),
                TcpStream::connect(address).await.unwrap(),
                TcpStream::connect(address).await.unwrap(),
            ];
            // Confirm that all handlers are serving before the race.
            for stream in &mut streams {
                command(stream, &[b"PING"], PONG).await;
            }
            test(streams).await;
        })
        .await;
        shutdown.send(true).unwrap();
        within(server).await.unwrap().unwrap();
        result.expect("concurrent clients timed out");
    }

    // These fixtures have fixed-size alternative replies, including bulk
    // values containing CRLF. Never split a reply at a payload delimiter.
    async fn exchange<const N: usize>(client: &mut TcpStream, wire: Vec<u8>) -> [u8; N] {
        client.write_all(&wire).await.unwrap();
        let mut reply = [0; N];
        client.read_exact(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn competing_pipelines_preserve_local_order_and_share_binary_writes() {
        with_clients(
            StorageLimits::default(),
            async |[mut a, mut b, mut reader]| {
                let pipeline = |key: &[u8], value: &[u8]| {
                    [
                        request(&[b"SET", key, value]),
                        request(&[b"GET", key]),
                        request(&[b"SET", b"shared", value]),
                    ]
                    .concat()
                };
                let (first, second) = tokio::join!(
                    exchange::<20>(&mut a, pipeline(b"a", b"\0\xff\r\n")),
                    exchange::<20>(&mut b, pipeline(b"b", b"\xfe\r\n\0")),
                );
                assert_eq!(&first, b"+OK\r\n$4\r\n\0\xff\r\n\r\n+OK\r\n");
                assert_eq!(&second, b"+OK\r\n$4\r\n\xfe\r\n\0\r\n+OK\r\n");

                // Both acknowledgements precede these checks. Neither writer
                // has priority based on the order that sockets became writable.
                let winner = exchange::<10>(&mut reader, request(&[b"GET", b"shared"])).await;
                assert!(matches!(
                    &winner,
                    b"$4\r\n\0\xff\r\n\r\n" | b"$4\r\n\xfe\r\n\0\r\n"
                ));
                command(&mut reader, &[b"GET", b"a"], b"$4\r\n\0\xff\r\n\r\n").await;
                command(&mut reader, &[b"GET", b"b"], b"$4\r\n\xfe\r\n\0\r\n").await;
                command(&mut reader, &[b"DBSIZE"], b":3\r\n").await;
            },
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn competing_deletes_and_exists_observe_whole_batches() {
        with_clients(
            StorageLimits::default(),
            async |[mut a, mut b, mut reader]| {
                for key in [b"a", b"b"] {
                    command(&mut reader, &[b"SET", key, b""], b"+OK\r\n").await;
                }
                let (first, second, seen) = tokio::join!(
                    exchange::<4>(&mut a, request(&[b"DEL", b"a", b"b", b"a"])),
                    exchange::<4>(&mut b, request(&[b"DEL", b"b", b"a"])),
                    exchange::<4>(&mut reader, request(&[b"EXISTS", b"a", b"b", b"b"])),
                );
                assert!(matches!(
                    (&first, &second),
                    (b":2\r\n", b":0\r\n") | (b":0\r\n", b":2\r\n")
                ));
                assert!(matches!(&seen, b":0\r\n" | b":3\r\n"));
                command(&mut reader, &[b"DBSIZE"], b":0\r\n").await;
            },
        )
        .await;
    }

    async fn try_insert(client: &mut TcpStream, key: &[u8], rejection: &[u8]) -> bool {
        client
            .write_all(&request(&[b"SET", key, b"v"]))
            .await
            .unwrap();
        match client.read_u8().await.unwrap() {
            b'+' => {
                expect_bytes(client, b"OK\r\n").await;
                true
            }
            b'-' => {
                expect_bytes(client, rejection).await;
                false
            }
            other => panic!("unexpected SET response prefix {other}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_insert_wins_and_the_rejected_client_can_reuse_capacity() {
        for (max_entries, max_payload_bytes, rejection) in [
            (2, 8, b"ERR storage entry limit exceeded\r\n".as_slice()),
            (3, 4, b"ERR storage payload limit exceeded\r\n"),
        ] {
            let limits = StorageLimits {
                max_entries,
                max_payload_bytes,
            };
            with_clients(limits, async |[mut a, mut b, mut reader]| {
                command(&mut reader, &[b"SET", b"k", b"1"], b"+OK\r\n").await;
                let (first, second) = tokio::join!(
                    try_insert(&mut a, b"a", rejection),
                    try_insert(&mut b, b"b", rejection),
                );
                assert_ne!(first, second);
                let (winner, loser, rejected) = if first {
                    (b"a", b"b", &mut b)
                } else {
                    (b"b", b"a", &mut a)
                };
                command(&mut reader, &[b"GET", winner], b"$1\r\nv\r\n").await;
                command(&mut reader, &[b"GET", loser], b"$-1\r\n").await;
                command(&mut reader, &[b"DBSIZE"], b":2\r\n").await;
                command(rejected, &[b"DEL", winner, winner], b":1\r\n").await;
                command(rejected, &[b"SET", loser, b"v"], b"+OK\r\n").await;
                command(&mut reader, &[b"GET", loser], b"$1\r\nv\r\n").await;
                command(&mut reader, &[b"GET", b"k"], b"$1\r\n1\r\n").await;
                command(&mut reader, &[b"DBSIZE"], b":2\r\n").await;
            })
            .await;
        }
    }
}

#[tokio::test]
async fn terminal_pipeline_and_partial_eof_release_permit_without_later_effects() {
    let config = ServerConfig {
        max_connections: 1,
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    let (address, shutdown, server) = start_server(config).await;
    let set = request(&[b"SET", b"k\0\xff", b"good"]);
    let forbidden = request(&[b"SET", b"k\0\xff", b"bad"]);
    let mut writer = within(TcpStream::connect(address)).await.unwrap();
    within(writer.write_all(&[set.as_slice(), b"*1\r\n$1\r\nx!", &forbidden].concat()))
        .await
        .unwrap();
    expect_bytes(&mut writer, &[b"+OK\r\n", PROTOCOL_ERROR].concat()).await;
    expect_eof(&mut writer).await;
    let mut partial = within(TcpStream::connect(address)).await.unwrap();
    within(partial.write_all(&forbidden[..forbidden.len() - 1]))
        .await
        .unwrap();
    within(partial.shutdown()).await.unwrap();
    expect_eof(&mut partial).await;
    let mut observer = within(TcpStream::connect(address)).await.unwrap();
    command(&mut observer, &[b"GET", b"k\0\xff"], b"$4\r\ngood\r\n").await;
    command(&mut observer, &[b"PING"], PONG).await;
    shutdown.send(true).unwrap();
    within(server).await.unwrap().unwrap();
    expect_eof(&mut observer).await;
}
