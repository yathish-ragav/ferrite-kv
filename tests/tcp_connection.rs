use std::future::Future;
use std::time::Duration;

use ferrite_kv::config::ServerConfig;
use ferrite_kv::protocol::DecoderLimits;
use ferrite_kv::server::{connection::handle_connection, listener};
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
        let task = tokio::spawn(handle_connection(server, config, receiver));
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

#[tokio::test]
async fn listener_can_serve_multiple_clients_with_the_connection_handler() {
    let config = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    let socket = within(listener::bind(&config)).await.unwrap();
    let address = socket.local_addr().unwrap();
    let (shutdown, receiver) = watch::channel(false);
    let listener_receiver = receiver.clone();
    let handler_config = config.clone();
    let server = tokio::spawn(listener::run(
        socket,
        config,
        listener_receiver,
        move |stream, _| handle_connection(stream, handler_config.clone(), receiver.clone()),
    ));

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
