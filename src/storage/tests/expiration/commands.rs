//! Command and real TCP checks using the same private clock as storage tests.

use super::*;
use crate::command::{Command, execute};
use crate::config::ServerConfig;
use crate::error::FerriteError;
use crate::protocol::Response;
use crate::server::{connection::handle_connection, listener};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const INTEGER_ERROR: &[u8] = b"-ERR value is not an integer or out of range\r\n";

fn expire(key: &'static [u8], seconds: i64) -> Command {
    Command::Expire {
        key: Bytes::from_static(key),
        seconds,
    }
}

#[tokio::test]
async fn typed_expiration_errors_and_remaining_time_at_signed_maximum() {
    within(async {
        let (db, clock) = timed(3, 1, 2);
        let ttl = || Command::Ttl("k".into());
        let range = Response::error("ERR value is not an integer or out of range");
        let clock_error = Response::error("ERR expiration clock unavailable");
        clock.set(807);
        db.set(b"k", b"v").await.unwrap();
        assert_eq!(
            execute(expire(b"k", 9_223_372_036_854_775), &db).await,
            Response::integer(1)
        );
        assert_eq!(
            execute(ttl(), &db).await,
            Response::integer(9_223_372_036_854_775)
        );
        clock.set(808);
        for key in [b"k".as_slice(), b"missing"] {
            for seconds in [9_223_372_036_854_775, 9_223_372_036_854_776, i64::MAX] {
                assert_eq!(execute(expire(key, seconds), &db).await, range);
            }
        }
        clock.failed.store(true, SeqCst);
        for key in [b"k".as_slice(), b"missing"] {
            assert_eq!(execute(expire(key, 1), &db).await, clock_error);
            assert_eq!(execute(expire(key, i64::MAX), &db).await, range);
        }
        assert_eq!(
            execute(ttl(), &db).await,
            Response::integer(9_223_372_036_854_775)
        );
        clock.failed.store(false, SeqCst);
        clock.set(i64::MAX as u64);
        assert_eq!(execute(ttl(), &db).await, Response::integer(0));
        clock.advance(1);
        assert_eq!(execute(ttl(), &db).await, Response::integer(-2));
        assert_eq!(
            execute(expire(b"k", i64::MIN), &db).await,
            Response::integer(0)
        );
        reconcile(&db, i64::MAX as u64 + 1, (0, 0, 0)).await;
    })
    .await;
}

struct Server {
    address: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<Result<(), FerriteError>>,
}

impl Server {
    async fn start(db: Arc<Store>) -> Self {
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            storage_limits: db.limits,
            storage_shards: ShardCount::new(db.shards.len()).unwrap(),
            max_connections: 2,
            ..ServerConfig::default()
        };
        let socket = listener::bind(&config).await.unwrap();
        let address = socket.local_addr().unwrap();
        let (shutdown, receiver) = watch::channel(false);
        let task = tokio::spawn(listener::run(
            socket,
            config.clone(),
            receiver.clone(),
            move |stream, _| {
                handle_connection(stream, config.clone(), db.clone(), receiver.clone())
            },
        ));
        Self {
            address,
            shutdown,
            task,
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(self.address).await.unwrap()
    }

    async fn stop(self) {
        self.shutdown.send(true).unwrap();
        self.task.await.unwrap().unwrap();
    }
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

async fn expect(stream: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    stream.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected);
}

async fn pipeline(stream: &mut TcpStream, cases: &[(&[&[u8]], &[u8])]) {
    let wire: Vec<_> = cases.iter().flat_map(|(args, _)| request(args)).collect();
    stream.write_all(&wire).await.unwrap();
    for (_, reply) in cases {
        expect(stream, reply).await;
    }
}

#[tokio::test]
async fn tcp_ttl_exact_rounding_and_visibility_at_every_boundary() {
    within(async {
        for shards in [1, 3, 16, 64] {
            let (db, clock) = timed(shards, 1, 4);
            let key = key_on(&db, shards - 1, 0xff);
            let db = Arc::new(db);
            let server = Server::start(db.clone()).await;
            let mut client = server.connect().await;
            clock.set(1000);
            pipeline(
                &mut client,
                &[
                    (&[b"TtL", &key], b":-2\r\n"),
                    (&[b"eXpIrE", &key, b"2"], b":0\r\n"),
                    (&[b"SET", &key, b"v"], b"+OK\r\n"),
                    (&[b"TTL", &key], b":-1\r\n"),
                    (&[b"EXPIRE", &key, b"2"], b":1\r\n"),
                ],
            )
            .await;
            for (time, seconds) in [
                (1500, 2),
                (1501, 1),
                (2500, 1),
                (2501, 0),
                (2999, 0),
                (3000, 0),
            ] {
                clock.set(time);
                let ttl = format!(":{seconds}\r\n");
                pipeline(
                    &mut client,
                    &[
                        (&[b"TTL", &key], ttl.as_bytes()),
                        (&[b"GET", &key], b"$1\r\nv\r\n"),
                        (&[b"EXISTS", &key, &key], b":2\r\n"),
                        (&[b"DBSIZE"], b":1\r\n"),
                    ],
                )
                .await;
            }
            clock.set(3001);
            pipeline(
                &mut client,
                &[
                    (&[b"TTL", &key], b":-2\r\n"),
                    (&[b"GET", &key], b"$-1\r\n"),
                    (&[b"EXISTS", &key, &key], b":0\r\n"),
                    (&[b"DBSIZE"], b":0\r\n"),
                    (&[b"EXPIRE", &key, b"2"], b":0\r\n"),
                ],
            )
            .await;
            reconcile(&db, 3001, (0, 0, 0)).await;
            server.stop().await;
        }
    })
    .await;
}

#[tokio::test]
async fn tcp_renewal_shortening_and_immediate_expiration() {
    within(async {
        for renewal_time in [999, 1000] {
            let (db, clock) = timed(1, 1, 1);
            let db = Arc::new(db);
            let server = Server::start(db.clone()).await;
            let mut client = server.connect().await;
            pipeline(
                &mut client,
                &[
                    (&[b"SET", b"", b""], b"+OK\r\n"),
                    (&[b"EXPIRE", b"", b"10"], b":1\r\n"),
                    (&[b"EXPIRE", b"", b"1"], b":1\r\n"),
                    (&[b"TTL", b""], b":1\r\n"),
                ],
            )
            .await;
            clock.set(renewal_time);
            pipeline(&mut client, &[(&[b"EXPIRE", b"", b"2"], b":1\r\n")]).await;
            clock.set(1001);
            pipeline(&mut client, &[(&[b"TTL", b""], b":2\r\n")]).await;
            clock.set(renewal_time + 2000);
            pipeline(
                &mut client,
                &[(&[b"GET", b""], b"$0\r\n\r\n"), (&[b"TTL", b""], b":0\r\n")],
            )
            .await;
            clock.advance(1);
            pipeline(
                &mut client,
                &[
                    (&[b"EXPIRE", b"", b"2"], b":0\r\n"),
                    (&[b"TTL", b""], b":-2\r\n"),
                ],
            )
            .await;
            clock.set(10001);
            pipeline(&mut client, &[(&[b"TTL", b""], b":-2\r\n")]).await;
            for seconds in [b"0".as_slice(), b"-1", b"-9223372036854775808"] {
                for volatile in [false, true] {
                    pipeline(&mut client, &[(&[b"SET", b"", b""], b"+OK\r\n")]).await;
                    if volatile {
                        pipeline(&mut client, &[(&[b"EXPIRE", b"", b"1"], b":1\r\n")]).await;
                    }
                    pipeline(
                        &mut client,
                        &[
                            (&[b"EXPIRE", b"", seconds], b":1\r\n"),
                            (&[b"EXPIRE", b"", seconds], b":0\r\n"),
                            (&[b"TTL", b""], b":-2\r\n"),
                        ],
                    )
                    .await;
                }
            }
            reconcile(&db, 10001, (0, 0, 0)).await;
            server.stop().await;
        }
    })
    .await;
}

#[tokio::test]
async fn tcp_binary_keys_m2_regression_and_set_deadline_commitment() {
    within(async {
        let (db, clock) = timed(16, 1, 8);
        let db = Arc::new(db);
        let server = Server::start(db.clone()).await;
        let mut client = server.connect().await;
        let key = b"K\0\xff\r\n";
        let value = b"\0\xfe\r";
        pipeline(
            &mut client,
            &[
                (&[b"PING"], b"+PONG\r\n"),
                (&[b"PING", value], b"$3\r\n\0\xfe\r\r\n"),
                (&[b"ECHO", value], b"$3\r\n\0\xfe\r\r\n"),
                (&[b"SET", key, value], b"+OK\r\n"),
                (&[b"EXPIRE", key, b"2"], b":1\r\n"),
                (&[b"TTL", b"k\0\xff\r\n"], b":-2\r\n"),
                (
                    &[b"SET", b"x", b""],
                    b"-ERR storage entry limit exceeded\r\n",
                ),
                (
                    &[b"SET", key, b"long"],
                    b"-ERR storage payload limit exceeded\r\n",
                ),
                (
                    &[b"SET", key, value, b"NX"],
                    b"-ERR unsupported SET options\r\n",
                ),
                (&[b"GET", key], b"$3\r\n\0\xfe\r\r\n"),
            ],
        )
        .await;
        clock.set(1501);
        pipeline(
            &mut client,
            &[
                (&[b"TTL", key], b":0\r\n"),
                (&[b"EXISTS", key, key], b":2\r\n"),
                (&[b"DBSIZE"], b":1\r\n"),
                (&[b"SET", key, value], b"+OK\r\n"),
                (&[b"TTL", key], b":-1\r\n"),
            ],
        )
        .await;
        clock.set(2001);
        pipeline(
            &mut client,
            &[
                (&[b"GET", key], b"$3\r\n\0\xfe\r\r\n"),
                (&[b"DEL", key, key], b":1\r\n"),
                (&[b"DBSIZE"], b":0\r\n"),
                (&[b"TTL", key], b":-2\r\n"),
            ],
        )
        .await;
        reconcile(&db, 2001, (0, 0, 0)).await;
        server.stop().await;
    })
    .await;
}

#[tokio::test]
async fn tcp_expiration_errors_fragmentation_and_terminal_framing() {
    within(async {
        let (db, clock) = timed(3, 1, 2);
        let db = Arc::new(db);
        let server = Server::start(db.clone()).await;
        let mut client = server.connect().await;
        let mut fragment = request(&[b"eXpIrE", b"k", b"1"]);
        assert_eq!(fragment.pop(), Some(b'\n'));
        let prefix = [request(&[b"SET", b"k", b"v"]), fragment].concat();
        client.write_all(&prefix).await.unwrap();
        expect(&mut client, b"+OK\r\n").await;
        let suffix = [vec![b'\n'], request(&[b"TTL", b"k"])].concat();
        client.write_all(&suffix).await.unwrap();
        expect(&mut client, b":1\r\n:1\r\n").await;
        pipeline(
            &mut client,
            &[
                (
                    &[b"EXPIRE"],
                    b"-ERR wrong number of arguments for EXPIRE\r\n",
                ),
                (
                    &[b"EXPIRE", b"k"],
                    b"-ERR wrong number of arguments for EXPIRE\r\n",
                ),
                (
                    &[b"EXPIRE", b"k", b"bad", b"NX"],
                    b"-ERR wrong number of arguments for EXPIRE\r\n",
                ),
                (&[b"TTL"], b"-ERR wrong number of arguments for TTL\r\n"),
                (
                    &[b"TTL", b"k", b""],
                    b"-ERR wrong number of arguments for TTL\r\n",
                ),
                (&[b"PEXPIRE", b"k", b"1"], b"-ERR unsupported command\r\n"),
                (&[b"PTTL", b"k"], b"-ERR unsupported command\r\n"),
                (&[b"PERSIST", b"k"], b"-ERR unsupported command\r\n"),
                (&[b"TTL", b"k"], b":1\r\n"),
            ],
        )
        .await;
        for seconds in [
            b"".as_slice(),
            b"-",
            b"+",
            b"+1",
            b"-0",
            b"00",
            b"01",
            b"-01",
            b" 1",
            b"1 ",
            b"1.0",
            b"1e2",
            b"1\0",
            b"1\r\n+injected",
            "١".as_bytes(),
            b"\xff",
            b"9223372036854775808",
            b"-9223372036854775809",
            b"100000000000000000000",
            b"9223372036854775807",
        ] {
            pipeline(
                &mut client,
                &[
                    (&[b"EXPIRE", b"k", seconds], INTEGER_ERROR),
                    (&[b"TTL", b"k"], b":1\r\n"),
                ],
            )
            .await;
        }
        clock.failed.store(true, SeqCst);
        pipeline(
            &mut client,
            &[
                (
                    &[b"EXPIRE", b"k", b"1"],
                    b"-ERR expiration clock unavailable\r\n",
                ),
                (&[b"TTL", b"k"], b":1\r\n"),
            ],
        )
        .await;
        clock.failed.store(false, SeqCst);
        // A malformed bulk terminator is terminal even with a valid EXPIRE suffix.
        let wire = [
            request(&[b"TTL", b"k"]),
            b"*2\r\n$3\r\nTTL\r\n$1\r\nkXX".to_vec(),
            request(&[b"EXPIRE", b"k", b"0"]),
        ]
        .concat();
        client.write_all(&wire).await.unwrap();
        expect(&mut client, b":1\r\n-ERR protocol error\r\n").await;
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        let mut next = server.connect().await;
        pipeline(
            &mut next,
            &[
                (&[b"TTL", b"k"], b":1\r\n"),
                (&[b"EXPIRE", b"k", b"-9223372036854775808"], b":1\r\n"),
                (&[b"TTL", b"k"], b":-2\r\n"),
            ],
        )
        .await;
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tcp_concurrent_expiration_and_connection_reuse_share_the_store() {
    within(async {
        let (db, clock) = timed(64, 1, 2);
        let db = Arc::new(db);
        let server = Server::start(db.clone()).await;
        let mut a = server.connect().await;
        let mut b = server.connect().await;
        pipeline(
            &mut a,
            &[
                (&[b"SET", b"k", b"v"], b"+OK\r\n"),
                (&[b"EXPIRE", b"k", b"1"], b":1\r\n"),
            ],
        )
        .await;
        clock.set(1000);
        pipeline(&mut b, &[(&[b"TTL", b"k"], b":0\r\n")]).await;
        let remove = request(&[b"EXPIRE", b"k", b"0"]);
        async fn remove_reply(stream: &mut TcpStream, wire: &[u8]) -> [u8; 4] {
            stream.write_all(wire).await.unwrap();
            let mut reply = [0; 4];
            stream.read_exact(&mut reply).await.unwrap();
            reply
        }
        let (first, second) =
            tokio::join!(remove_reply(&mut a, &remove), remove_reply(&mut b, &remove));
        let mut replies = [first, second];
        replies.sort();
        assert_eq!(replies, [*b":0\r\n", *b":1\r\n"]);
        pipeline(
            &mut a,
            &[
                (&[b"TTL", b"k"], b":-2\r\n"),
                (&[b"SET", b"k", b"v"], b"+OK\r\n"),
                (&[b"EXPIRE", b"k", b"2"], b":1\r\n"),
            ],
        )
        .await;
        drop(a);
        let mut c = server.connect().await;
        pipeline(
            &mut c,
            &[
                (&[b"TTL", b"k"], b":2\r\n"),
                (&[b"GET", b"k"], b"$1\r\nv\r\n"),
            ],
        )
        .await;
        clock.set(3001);
        pipeline(
            &mut b,
            &[
                (&[b"TTL", b"k"], b":-2\r\n"),
                (&[b"DEL", b"k", b"k"], b":0\r\n"),
            ],
        )
        .await;
        reconcile(&db, 3001, (0, 0, 0)).await;
        server.stop().await;
        assert_eq!(c.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(b.read(&mut [0]).await.unwrap(), 0);
    })
    .await;
}
