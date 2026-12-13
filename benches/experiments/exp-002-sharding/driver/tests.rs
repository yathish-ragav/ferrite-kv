use std::ffi::OsString;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

use super::config::{Config, Distribution, Mix, Mode};
use super::metrics::{Counts, Metrics, Window};
use super::oracle::Oracle;
use super::resp::{Connection, Reply, parse};
use super::workload::{
    BLOCK_LEN, DBSIZE, Dataset, Descriptor, FINGERPRINT_OFFSET, KEY_COUNT, Op, PING, SEQUENCE_LEN,
    SMOKE_OPERATIONS, Sequence, SplitMix64, fingerprint_bytes, key, stream_seeds, value,
};
use super::{Failure, Fault, report, runner};

const TEST_TIMEOUT: Duration = Duration::from_secs(3);

fn args() -> [&'static str; 18] {
    [
        "--server",
        "127.0.0.1:4000",
        "--clients",
        "64",
        "--mix",
        "95/5",
        "--distribution",
        "uniform",
        "--seed",
        "200200",
        "--warmup-seconds",
        "1",
        "--measurement-seconds",
        "2",
        "--workers",
        "4",
        "--mode",
        "measure",
    ]
}

fn config(args: impl IntoIterator<Item = &'static str>) -> Result<Config, Fault> {
    Config::parse(args.into_iter().map(OsString::from))
}

fn smoke(address: SocketAddr) -> Config {
    Config::parse(
        args()
            .into_iter()
            .enumerate()
            .map(|(index, arg)| match index {
                1 => OsString::from(address.to_string()),
                3 => OsString::from("16"),
                11 | 13 => OsString::from("0"),
                17 => OsString::from("smoke"),
                _ => OsString::from(arg),
            }),
    )
    .unwrap()
}

#[test]
fn cli_accepts_the_matrix_and_128_client_hot_pilot() {
    for clients in ["1", "16", "64", "128"] {
        for mix in ["100/0", "95/5", "50/50"] {
            for workers in ["4", "8"] {
                for distribution in ["uniform", "hot"] {
                    let mut args = args();
                    args[1] = "[::1]:4000";
                    args[3] = clients;
                    args[5] = mix;
                    args[7] = distribution;
                    args[15] = workers;
                    assert_eq!(
                        config(args).is_ok(),
                        distribution == "uniform" || ["64", "128"].contains(&clients)
                    );
                }
            }
        }
    }
    for seed in [
        "0",
        "200200",
        "200201",
        "200202",
        "200203",
        "200204",
        "200205",
        "18446744073709551615",
    ] {
        let mut args = args();
        args[9] = seed;
        args[11] = "300";
        args[13] = "300";
        assert!(config(args).is_ok());
    }
}

#[test]
fn cli_rejects_missing_unknown_duplicate_and_invalid_values() {
    let mut options = args().to_vec();
    assert!(config(options[..17].iter().copied()).is_err());
    assert!(config(options[..16].iter().copied()).is_err());
    options.extend(["--clients", "64"]);
    assert_eq!(
        config(options).unwrap_err(),
        Fault::Error("duplicate_option")
    );
    for (index, invalid) in [
        (0, "--wat"),
        (0, "--server=127.0.0.1:4000"),
        (1, "localhost:4000"),
        (1, "127.0.0.1:0"),
        (1, "192.0.2.1:4000"),
        (1, "0.0.0.0:4000"),
        (1, "[::]:4000"),
        (1, "[::1%1]:4000"),
        (1, "127.0.0.1"),
        (3, "2"),
        (3, "129"),
        (3, "0"),
        (3, "064"),
        (5, "99/1"),
        (7, "skew"),
        (9, "18446744073709551616"),
        (11, "-1"),
        (11, "+1"),
        (11, "0"),
        (11, "301"),
        (11, "--seed"),
        (13, "1.5"),
        (13, "18446744073709551616"),
        (13, "0"),
        (15, "0"),
        (15, "16"),
        (17, "benchmark"),
    ] {
        let mut args = args();
        args[index] = invalid;
        assert!(config(args).is_err(), "{invalid}");
    }
}

#[test]
fn cli_distinguishes_fixed_smoke_from_timed_measurement() {
    let configuration = smoke("127.0.0.1:4000".parse().unwrap());
    assert_eq!(configuration.mode, Mode::Smoke);
    assert!(configuration.warmup.is_zero() && configuration.measurement.is_zero());
    assert_eq!(config(args()).unwrap().mode, Mode::Measure);
    let mut args = args();
    args[17] = "smoke";
    assert!(config(args).is_err());
    args[11] = "0";
    args[13] = "0";
    args[5] = "100/0";
    assert!(config(args).is_err());
    args[5] = "50/50";
    assert!(config(args).is_ok());
}

#[test]
fn splitmix_and_seed_derivation_match_golden_vectors() {
    let mut rng = SplitMix64(0);
    assert_eq!(
        std::array::from_fn::<_, 5, _>(|_| rng.next()),
        [
            0xe220_a839_7b1d_cdaf,
            0x6e78_9e6a_a1b9_65f4,
            0x06c4_5d18_8009_454f,
            0xf88b_b8a8_724c_81ec,
            0x1b39_896a_51a8_749b
        ]
    );
    for (seed, client, expected) in [
        (200200, 0, (0x8022_dd67_36c5_32c3, 0xaafc_5555_a701_a4e9)),
        (200200, 1, (0x095e_60d4_c2a4_caf6, 0x72d4_3dca_e77b_9c08)),
        (200205, 127, (0x689f_dd76_42b1_8724, 0xcd63_0e2b_83f8_7c71)),
        (u64::MAX, 0, (0x173b_241b_c43c_b7bd, 0x995b_7885_9412_95bc)),
    ] {
        assert_eq!(stream_seeds(seed, client), expected);
    }
    let mut rejection = SplitMix64(0x9e37_79b9_7f4a_7c15u64.wrapping_neg());
    assert_eq!(rejection.bounded(5), SplitMix64(0).next() % 5);
    assert_eq!(rejection.next(), 0x6e78_9e6a_a1b9_65f4);
}

#[test]
fn dataset_matches_golden_keys_values_and_frames() {
    assert_eq!(key(0), *b"k000000000000000");
    assert_eq!(key(42), *b"k000000000000042");
    assert_eq!(key(32_767), *b"k000000000032767");
    let dataset = Dataset::prepare().unwrap();
    for (index, variant, hash) in [
        (0, 0, 0x9e8b_ed2f_d579_d195),
        (42, 2, 0x2135_4cc2_ed2e_d719),
        (32767, 1, 0x4994_5fb2_32e8_487e),
    ] {
        let value = value(index, variant);
        assert_eq!(value.len(), 256);
        assert_eq!(fingerprint_bytes(FINGERPRINT_OFFSET, &value), hash);
        assert_eq!(dataset.value(index, variant), value);
        let request = dataset.frame(Descriptor::new(Op::Set, index), variant);
        assert_eq!(request.len(), 300);
        assert_eq!(&request[..18], b"*3\r\n$3\r\nSET\r\n$16\r\n");
        assert_eq!(&request[18..34], key(index));
        assert_eq!(&request[34..42], b"\r\n$256\r\n");
        assert_eq!(&request[42..298], value);
        assert_eq!(&request[298..], b"\r\n");
    }
    assert_eq!(
        dataset.frame(Descriptor::new(Op::Get, 42), 0),
        b"*2\r\n$3\r\nGET\r\n$16\r\nk000000000000042\r\n"
    );
    assert_eq!(KEY_COUNT * (36 + 3 * 300), 30_670_848);
}

#[test]
fn operation_blocks_are_exact_and_key_and_operation_streams_are_independent() {
    let generate =
        |mix, distribution| Sequence::generate(200200, 0, mix, distribution, SEQUENCE_LEN).unwrap();
    let reference = generate(Mix::Get95, Distribution::Uniform);
    let hot = generate(Mix::Get95, Distribution::Hot);
    for mix in [Mix::GetOnly, Mix::Get95, Mix::Get50] {
        let stream = generate(mix, Distribution::Uniform);
        for first in (0..SEQUENCE_LEN).step_by(BLOCK_LEN) {
            let mut sets = 0;
            for index in first..first + BLOCK_LEN {
                let index = index as u64;
                sets += usize::from(stream.at(index).op() == Op::Set);
                assert_eq!(stream.at(index).key(), reference.at(index).key());
                assert_eq!(hot.at(index).op(), reference.at(index).op());
            }
            assert_eq!(sets, mix.set_count());
        }
    }
    let first_two_sets: Vec<_> = (0..40)
        .filter(|&i| reference.at(i).op() == Op::Set)
        .collect();
    assert_eq!(first_two_sets, [8, 35]);
    assert_eq!(reference.at(0).bytes(), [0x1b, 0x11, 0, 0]);
    assert_eq!(reference.at(1).bytes(), [0x4b, 0x04, 0, 0]);
}

#[test]
fn key_samples_span_keyspace_with_expected_deterministic_skew() {
    for (distribution, zero_min, zero_max, distinct_min) in [
        (Distribution::Uniform, 1, 20, 32_000),
        (Distribution::Hot, 129_000, 133_000, 19_000),
    ] {
        let seq = Sequence::generate(200200, 7, Mix::Get95, distribution, SEQUENCE_LEN).unwrap();
        let mut counts = vec![0; KEY_COUNT];
        for i in 0..seq.len() {
            counts[seq.at(i as u64).key()] += 1;
        }
        assert!((zero_min..=zero_max).contains(&counts[0]));
        assert!(counts.iter().filter(|&&count| count != 0).count() >= distinct_min);
        assert_eq!(counts.iter().sum::<usize>(), SEQUENCE_LEN);
    }
}

#[test]
fn sequence_fingerprints_and_cycle_positions_are_stable() {
    assert_eq!(std::mem::size_of::<Descriptor>(), 4);
    assert_eq!(SEQUENCE_LEN * 4 * 128, 80 * 1024 * 1024);
    for (seed, client, mix, distribution, length, hash) in [
        (
            200200,
            0,
            Mix::Get95,
            Distribution::Uniform,
            SMOKE_OPERATIONS,
            0x2683_dfd6_f0b8_588f,
        ),
        (
            200200,
            1,
            Mix::Get95,
            Distribution::Uniform,
            SMOKE_OPERATIONS,
            0x1c5f_dbec_37fe_1e07,
        ),
        (
            200200,
            0,
            Mix::Get95,
            Distribution::Uniform,
            SEQUENCE_LEN,
            0x24d0_5d0a_5133_0011,
        ),
        (
            200200,
            1,
            Mix::Get50,
            Distribution::Hot,
            SEQUENCE_LEN,
            0xd2f7_dbd3_c68e_1f8d,
        ),
        (
            200205,
            127,
            Mix::GetOnly,
            Distribution::Hot,
            SEQUENCE_LEN,
            0xf4d6_3f3b_ec10_1a5a,
        ),
    ] {
        let seq = Sequence::generate(seed, client, mix, distribution, length).unwrap();
        assert_eq!(seq.fingerprint, hash);
        assert_eq!(seq.len(), length);
        assert_eq!(seq.at(length as u64), seq.at(0));
        assert_eq!(seq.at(3 * length as u64 + 17), seq.at(17));
    }
    // Server addresses can vary with server topology, while generation has no endpoint or shard input.
    let first = config(args()).unwrap();
    let mut second_args = args();
    second_args[1] = "127.0.0.1:4001";
    let second = config(second_args).unwrap();
    assert_ne!(first.server, second.server);
    let generate = |cfg: &Config| {
        Sequence::generate(cfg.seed, 0, cfg.mix, cfg.distribution, SEQUENCE_LEN)
            .unwrap()
            .fingerprint
    };
    assert_eq!(generate(&first), generate(&second));
}

#[test]
fn oracle_checks_write_masks_observations_and_key_identity() {
    let dataset = Dataset::prepare().unwrap();
    let mut even = Oracle::default();
    let mut odd = Oracle::default();
    even.acknowledge(1, 1);
    odd.acknowledge(2, 2);
    even.acknowledge(3, 1);
    odd.acknowledge(3, 2);
    even.observe(&dataset, 3, dataset.value(3, 2), true)
        .unwrap();
    assert!(even.reconcile().is_err());
    even.merge(&odd);
    even.reconcile().unwrap();
    for (index, allowed) in [
        (0, [true, false, false]),
        (1, [false, true, false]),
        (2, [false, false, true]),
        (3, [false, true, true]),
    ] {
        for (variant, expected) in allowed.into_iter().enumerate() {
            assert_eq!(
                even.verify_final(&dataset, index, dataset.value(index, variant as u8))
                    .is_ok(),
                expected
            );
        }
    }
    assert!(even.verify_final(&dataset, 1, dataset.value(2, 1)).is_err());
    assert!(
        even.observe(&dataset, 1, dataset.value(1, 1), false)
            .is_err()
    );
    let mut unsupported = value(1, 1);
    unsupported[8] = 3;
    assert!(even.observe(&dataset, 1, &unsupported, true).is_err());
    let mut corrupt = value(1, 1);
    corrupt[255] ^= 1;
    assert!(even.observe(&dataset, 1, &corrupt, true).is_err());
    let mut readonly = Oracle::default();
    readonly
        .observe(&dataset, 9, dataset.value(9, 0), false)
        .unwrap();
    assert!(
        readonly
            .verify_final(&dataset, 9, dataset.value(9, 2))
            .is_err()
    );
    assert!(
        readonly
            .observe(&dataset, 9, dataset.value(9, 2), false)
            .is_err()
    );
    readonly
        .observe(&dataset, 9, dataset.value(9, 2), true)
        .unwrap();
    assert_eq!(
        readonly.reconcile(),
        Err((Fault::Error("observed_variant_without_acknowledgment"), 9))
    );
}

fn bulk(value: &[u8; 256]) -> Vec<u8> {
    [b"$256\r\n".as_slice(), value, b"\r\n"].concat()
}

#[test]
fn parser_accepts_all_fragment_boundaries_and_rejects_invalid_headers_and_lengths() {
    let bytes = bulk(&value(42, 2));
    assert!(bytes.contains(&0) && bytes.contains(&255));
    for len in 0..bytes.len() {
        assert_eq!(parse(&bytes[..len]), Ok(None), "{len}");
    }
    assert!(parse(&bytes).unwrap().is_some());
    assert!(parse(b":-9223372036854775808\r\n").unwrap().is_some());
    assert!(parse(b":9223372036854775807\r\n").unwrap().is_some());
    for invalid in [
        b"$-1\r\n".as_slice(),
        b"$-2\r\n",
        b"$0256\r\n",
        b"$255\r\n",
        b"$257\r\n",
        b"$99999999999999999999999\r\n",
        b":9223372036854775808\r\n",
        b":+1\r\n",
        b":-0\r\n",
        b":01\r\n",
        b":foo\r\n",
        b":\r\n",
        b"+wrong\r\n",
        b"+PONG\n",
        b"+PO\rNG\r\n",
        b"*0\r\n",
        b"-ERR\r\n",
        b"+aaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        assert!(parse(invalid).is_err(), "{invalid:?}");
    }
    let mut malformed = bytes;
    *malformed.last_mut().unwrap() = b'!';
    assert_eq!(
        parse(&malformed),
        Err(Fault::Error("malformed_bulk_terminator"))
    );
}

async fn connection_pair() -> (Connection, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = Connection::connect(
        listener.local_addr().unwrap(),
        Instant::now() + TEST_TIMEOUT,
    )
    .await
    .unwrap();
    let (server, _) = listener.accept().await.unwrap();
    (client, server)
}

#[tokio::test]
async fn connection_preserves_fragments_and_coalesced_pipeline_replies() {
    timeout(TEST_TIMEOUT, async {
        let (mut client, mut server) = connection_pair().await;
        let value = value(42, 2);
        let frame = bulk(&value);
        let send = async {
            server.write_all(&frame[..5]).await.unwrap();
            tokio::task::yield_now().await;
            server.write_all(&frame[5..]).await.unwrap();
            server
                .write_all(&[b"+OK\r\n+PONG\r\n".as_slice(), b":32768\r\n"].concat())
                .await
                .unwrap();
            let mut end = [0];
            assert_eq!(server.read(&mut end).await.unwrap(), 0);
            server.shutdown().await.unwrap();
        };
        let receive = async {
            assert_eq!(client.receive().await.unwrap(), Reply::Bulk(&value));
            assert_eq!(client.receive().await.unwrap(), Reply::Ok);
            assert_eq!(client.receive().await.unwrap(), Reply::Pong);
            assert_eq!(client.receive().await.unwrap(), Reply::Integer(32768));
            client.finish(Instant::now() + TEST_TIMEOUT).await.unwrap();
        };
        tokio::join!(send, receive);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn connection_reports_truncation_clean_eof_and_trailing_bytes() {
    timeout(TEST_TIMEOUT, async {
        for (sent, reason) in [
            (b"$256\r\n\0\r\xff".as_slice(), "truncated_response"),
            (b"", "unexpected_eof"),
        ] {
            let (mut client, mut server) = connection_pair().await;
            server.write_all(sent).await.unwrap();
            server.shutdown().await.unwrap();
            assert_eq!(client.receive().await, Err(Fault::Error(reason)));
        }
        let (mut client, mut server) = connection_pair().await;
        server.write_all(b"+OK\r\n+OK\r\n").await.unwrap();
        assert_eq!(client.receive().await.unwrap(), Reply::Ok);
        assert_eq!(
            client.finish(Instant::now() + TEST_TIMEOUT).await,
            Err(Fault::Error("additional_response"))
        );

        let (mut client, mut server) = connection_pair().await;
        let after_half_close = async {
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
            server.write_all(b"+OK\r\n").await.unwrap();
        };
        let finish = client.finish(Instant::now() + TEST_TIMEOUT);
        let (result, ()) = tokio::join!(finish, after_half_close);
        assert_eq!(result, Err(Fault::Error("additional_response")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn request_admission_stops_at_deadline_and_operation_uses_one_total_timeout() {
    timeout(TEST_TIMEOUT, async {
        let (mut client, mut server) = connection_pair().await;
        let mut attempt = None;
        let now = Instant::now();
        let skipped = client
            .request(PING, now, now + TEST_TIMEOUT, &mut attempt)
            .await
            .unwrap();
        assert!(skipped.is_none());
        assert!(attempt.is_none());
        assert_eq!(
            server.try_read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let serve = async {
            let mut request = [0; PING.len()];
            server.read_exact(&mut request).await.unwrap();
            assert_eq!(request, PING);
            server.write_all(b"+PO").await.unwrap();
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        };
        let request = async {
            let end = Instant::now() + Duration::from_secs(1);
            let error = client
                .request(PING, end, end, &mut attempt)
                .await
                .err()
                .unwrap();
            assert_eq!(error, Fault::Timeout("operation_timeout"));
            assert!(attempt.is_some());
            drop(client);
        };
        tokio::join!(request, serve);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn initial_nonempty_store_is_rejected_before_population() {
    timeout(TEST_TIMEOUT, async {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let config = smoke(listener.local_addr().unwrap());
        let fake = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut ping = [0; PING.len()];
            socket.read_exact(&mut ping).await.unwrap();
            assert_eq!(ping, PING);
            socket.write_all(b"+PONG\r\n").await.unwrap();
            let mut dbsize = [0; DBSIZE.len()];
            socket.read_exact(&mut dbsize).await.unwrap();
            assert_eq!(dbsize, DBSIZE);
            socket.write_all(b":1\r\n").await.unwrap();
            assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        };
        let (result, ()) = tokio::join!(runner::run(&config), fake);
        let failure = result.err().unwrap();
        assert_eq!(failure.phase, "setup");
        assert_eq!(failure.fault, Fault::Error("unexpected_control_reply"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn smoke_checks_full_dataset_with_production_loopback_handler() {
    use ferrite_kv::config::ServerConfig;
    use ferrite_kv::server::{connection, listener};
    use ferrite_kv::storage::{ShardCount, Store};

    let settings = ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        storage_shards: ShardCount::new(4).unwrap(),
        ..ServerConfig::default()
    };
    let listener = listener::bind(&settings).await.unwrap();
    let config = smoke(listener.local_addr().unwrap());
    let store = Arc::new(
        Store::with_shard_count(settings.storage_limits, settings.storage_shards).unwrap(),
    );
    let (stop, signal) = watch::channel(false);
    let server = listener::run(
        listener,
        settings.clone(),
        signal.clone(),
        move |stream, _| {
            connection::handle_connection(
                stream,
                settings.clone(),
                Arc::clone(&store),
                signal.clone(),
            )
        },
    );
    let check = async {
        let result = runner::run(&config).await;
        stop.send_replace(true);
        result
    };
    let (server, result) = timeout(Duration::from_secs(30), async {
        tokio::join!(server, check)
    })
    .await
    .unwrap();
    server.unwrap();
    let report = result.as_ref().unwrap();
    assert!(report.aggregate.is_none());
    assert_eq!(report.sequence_len, 40);
    assert_eq!(report.warmup, Counts([608, 32]));
    assert_eq!(report.cohort, Counts([608, 32]));
    assert_eq!(report.clients.len(), 16);
    let mut output = Vec::new();
    super::report::write(&mut output, Some(&config), &result).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("\"fingerprint\":\"d74055293b888f79\""));
    assert!(output.contains("\"measurement\":null"));
    assert!(output.contains("\"correctness\":\"verified\""));
}

#[test]
fn reports_keep_invalid_metrics_absent_and_emit_bounded_synthetic_measurement() {
    let mut args = args();
    args[3] = "1";
    let config = config(args).unwrap();
    let mut output = Vec::new();
    let result = Err(Failure::new("cohort", Fault::Timeout("operation_timeout"))
        .client(0)
        .operation(Op::Set, 17, true));
    report::write(&mut output, Some(&config), &result).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.lines().count(), 1);
    assert!(output.contains(
        "\"status\":\"invalid\",\"correctness\":\"unverified\",\"errors\":0,\"timeouts\":1"
    ));
    assert!(output.contains("\"cohort\":null,\"clients\":null,\"measurement\":null"));
    assert!(output.contains("\"operation\":\"set\",\"key_index\":17,\"write_attempted\":true"));

    let start = Instant::now();
    let window = Window::new(start, config.measurement);
    let mut metric = Metrics::new(config.measurement);
    metric
        .record(window, Op::Get, start, start + Duration::from_nanos(128))
        .unwrap();
    metric.verify(Counts([1, 0])).unwrap();
    let mut aggregate = Metrics::new(config.measurement);
    aggregate.merge(&metric).unwrap();
    let fixture = runner::Report {
        clients: vec![runner::ClientReport {
            warmup: runner::Progress::default(),
            cohort: runner::Progress {
                attempted: Counts([1, 0]),
                successful: Counts([1, 0]),
            },
            fingerprint: 0,
            metrics: Some(metric),
        }],
        sequence_len: SEQUENCE_LEN,
        aggregate: Some(aggregate),
        warmup: Counts::default(),
        cohort: Counts([1, 0]),
    };
    let mut output = Vec::new();
    report::write(&mut output, Some(&config), &Ok(fixture)).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.lines().count(), 1);
    assert!(output.contains("\"in_window\":[1,0],\"late\":[0,0]"));
    assert!(output.contains("\"min_ns\":128,\"max_ns\":128,\"p50_ns\":129"));
    assert!(output.contains("\"set\":{\"count\":0,\"sum_ns\":0,\"min_ns\":null,\"max_ns\":null,\"p50_ns\":null,\"p95_ns\":null,\"p99_ns\":null,\"buckets\":[]}}"));
}
