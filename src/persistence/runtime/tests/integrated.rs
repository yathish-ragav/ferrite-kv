//! R17 common scenario. The transcript, expected resident map and journal
//! payloads are specified independently of the command and persistence codecs.
use super::*;
use crate::{
    config::SecurityPolicy,
    metrics::Field::*,
    persistence::{
        Format, ReplayOptions,
        owner::Durability,
        owner::tests::{
            Manual, integrated_script, integrated_snapshot,
            m7d::{crc, raw_record},
        },
    },
    server::listener::BoundListener,
    storage::{
        MemoryPolicy, ShardCount, StorageLimits, exclusive::tests::Residents,
        tests as storage_tests,
    },
};
use std::{fs, net::SocketAddr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

const SCRATCH: &[u8] = b"p\0";
const A: &[u8] = b"a\0";
const B: &[u8] = b"b\xff";
const C: &[u8] = b"c\r";
const D: &[u8] = b"d\n";
const VALUE: &[u8] = b"\0\xff";
const BULK: &[u8] = b"$2\r\n\0\xff\r\n";
const NIL: &[u8] = b"$-1\r\n";
const EMPTY: &[u8] = b"$0\r\n\r\n";
const OK: &[u8] = b"+OK\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const NOAUTH: &[u8] = b"-NOAUTH Authentication required.\r\n";
const MEMORY: &[u8] = b"-ERR storage memory limit exceeded\r\n";
const ENTRY: &[u8] = b"-ERR storage entry limit exceeded\r\n";
const LIMITS: StorageLimits = StorageLimits {
    max_entries: 3,
    max_payload_bytes: 32,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pressure {
    Unbounded,
    Finite,
    Sampled,
}

impl Pressure {
    fn policy(self) -> MemoryPolicy {
        match self {
            Self::Unbounded => MemoryPolicy::noeviction(None),
            Self::Finite => MemoryPolicy::noeviction(Some(520)),
            Self::Sampled => MemoryPolicy::sampled_lru(520),
        }
        .unwrap()
    }
    fn final_state(self) -> Residents {
        let mut state = Residents::from([(D.to_vec(), (VALUE.to_vec(), Some(3001)))]);
        if self != Self::Finite {
            state.insert(C.to_vec(), (VALUE.to_vec(), None));
        }
        state
    }
}

#[derive(Clone, Copy)]
enum Event {
    Ordinary,
    Rejected,
    Denied,
    Login,
    BadLogin,
    Invalid,
    Local,
}
use Event::*;

#[derive(Default)]
struct Counts {
    frames: u64,
    responses: u64,
    ordinary: u64,
    rejected: u64,
    denied: u64,
    login: u64,
    bad_login: u64,
    invalid: u64,
}

type Exchange<'a> = (&'a [&'a [u8]], &'a [u8], Event);

async fn exact(socket: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    socket.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected, "reply bytes");
}

impl Counts {
    async fn pipeline(&mut self, socket: &mut TcpStream, steps: &[Exchange<'_>]) {
        let request: Vec<_> = steps.iter().flat_map(|(args, _, _)| wire(args)).collect();
        let reply: Vec<_> = steps
            .iter()
            .flat_map(|(_, bytes, _)| bytes.iter().copied())
            .collect();
        // The first pipeline crosses a frame-header write boundary. TCP may
        // coalesce the chunks; the retained R7 cases control decoder splits.
        if self.frames == 0 {
            socket.write_all(&request[..1]).await.unwrap();
            socket.write_all(&request[1..]).await.unwrap();
        } else {
            socket.write_all(&request).await.unwrap();
        }
        exact(socket, &reply).await;
        for (_, _, event) in steps {
            self.frames += 1;
            self.responses += 1;
            match event {
                Ordinary => self.ordinary += 1,
                Rejected => {
                    self.ordinary += 1;
                    self.rejected += 1;
                }
                Denied => self.denied += 1,
                Login => self.login += 1,
                BadLogin => {
                    self.bad_login += 1;
                    self.denied += 1;
                }
                Invalid => self.invalid += 1,
                Local => {}
            }
        }
    }

    fn reconcile(&self, m: &Metrics, pressure: Pressure, persistent: bool) {
        let residents = pressure.final_state();
        let payload: usize = residents.iter().map(|(k, (v, _))| k.len() + v.len()).sum();
        for (field, expected) in [
            (ConnectionsAcceptedTotal, 2),
            (ConnectionsClosedTotal, 2),
            (ConnectionsActive, 0),
            (CloseProtocolTotal, 1),
            (CloseQuitTotal, 1),
            (ProtocolErrorsTotal, 1),
            (FramesDecodedTotal, self.frames),
            (ResponsesWrittenTotal, self.responses),
            (AuthorizationDeniedTotal, self.denied),
            (AuthSuccessTotal, self.login),
            (AuthFailureTotal, self.bad_login),
            (CommandErrorsTotal, self.invalid),
            (OrdinaryStartedTotal, self.ordinary),
            (OrdinaryResultsTotal, self.ordinary),
            (OrdinaryRejectedTotal, self.rejected),
            (StoragePayloadRejectedTotal, 1),
            (
                StorageEntryRejectedTotal,
                u64::from(pressure == Pressure::Unbounded),
            ),
            (
                StorageMemoryRejectedTotal,
                if pressure == Pressure::Finite { 2 } else { 0 },
            ),
            (EvictedLiveTotal, u64::from(pressure == Pressure::Sampled)),
            (ExpiredRemovedTotal, 1),
            (MaintenanceCyclesTotal, 0),
            (MaintenanceInspectedTotal, 0),
            (MaintenanceRemovedTotal, 0),
            (HandlerPanicsTotal, 0),
            (AcceptErrorsTotal, 0),
            (ClockFailureReportsTotal, 0),
            (StorageRecordRejectedTotal, 0),
            (StorageReservationRejectedTotal, 0),
            (CounterSaturated, 0),
            (GaugeSaturated, 0),
            (ResidentEntries, residents.len() as u64),
            (ResidentPayloadBytes, payload as u64),
            (
                ResidentChargeBytes,
                (payload + residents.len() * 256) as u64,
            ),
        ] {
            assert_eq!(m.get(field), expected, "{field:?}");
        }
        for field in [
            CloseEofTotal,
            CloseIoErrorTotal,
            CloseIdleTimeoutTotal,
            CloseFrameTimeoutTotal,
            CloseWriteTimeoutTotal,
            CloseLoginTimeoutTotal,
            CloseAuthBudgetTotal,
            CloseShutdownTotal,
            CloseEncodeTotal,
            CloseSetupTotal,
            CloseOwnerTotal,
            CloseCancelledTotal,
        ] {
            assert_eq!(m.get(field), 0, "{field:?}");
        }
        if persistent {
            for field in [
                QueuePending,
                QueueExecuting,
                QueueDiscardedTotal,
                QueueReplyLostTotal,
                OwnerFailuresTotal,
                AofBarrierFailuresTotal,
            ] {
                assert_eq!(m.get(field), 0, "{field:?}");
            }
            // Two PINGs and one ECHO return locally without entering the FIFO.
            assert_eq!(m.get(QueueHandoffTotal), self.ordinary - 3);
            assert_eq!(m.get(QueueTurnCompletedTotal), self.ordinary - 3);
        }
    }
}

async fn scenario(
    address: SocketAddr,
    required: bool,
    pressure: Pressure,
    time: Arc<Manual>,
) -> Counts {
    let mut count = Counts::default();
    let mut client = TcpStream::connect(address).await.unwrap();
    if required {
        count
            .pipeline(
                &mut client,
                &[
                    (&[b"SET", b"denied", b"x"], NOAUTH, Denied),
                    (&[b"INFO", b"reliability"], NOAUTH, Denied),
                    (
                        &[b"AUTH", b"wrong"],
                        b"-WRONGPASS invalid username-password pair\r\n",
                        BadLogin,
                    ),
                    (&[b"AUTH", &[b'a'; 64]], OK, Login),
                    (&[b"PING"], PONG, Ordinary),
                ],
            )
            .await;
    } else {
        count
            .pipeline(&mut client, &[(&[b"PING"], PONG, Ordinary)])
            .await;
    }
    count
        .pipeline(
            &mut client,
            &[
                (
                    &[b"SET", b"oversize", &[0; 33]],
                    b"-ERR storage payload limit exceeded\r\n",
                    Rejected,
                ),
                (&[b"SET", SCRATCH, &[0; 30]], OK, Ordinary),
                (&[b"DEL", SCRATCH, SCRATCH], b":1\r\n", Ordinary),
                (&[b"SET", A, VALUE], OK, Ordinary),
                (&[b"SET", B, b""], OK, Ordinary),
                (&[b"GET", A], BULK, Ordinary),
                (&[b"GET", B], EMPTY, Ordinary),
                (&[b"SET", B, VALUE], OK, Ordinary),
                (&[b"EXPIRE", B, b"1"], b":1\r\n", Ordinary),
                (&[b"TTL", B], b":1\r\n", Ordinary),
                (&[b"EXISTS", B, B, A], b":3\r\n", Ordinary),
                (
                    &[b"GET"],
                    b"-ERR wrong number of arguments for GET\r\n",
                    Invalid,
                ),
                (&[b"ECHO", VALUE], BULK, Ordinary),
                (&[b"DBSIZE"], b":2\r\n", Ordinary),
            ],
        )
        .await;
    time.set(2000);
    let finite = pressure == Pressure::Finite;
    let sampled = pressure == Pressure::Sampled;
    let size = if pressure == Pressure::Unbounded {
        b":3\r\n"
    } else {
        b":2\r\n"
    };
    count
        .pipeline(
            &mut client,
            &[
                (&[b"TTL", B], b":0\r\n", Ordinary),
                (&[b"GET", B], BULK, Ordinary),
                (&[b"EXISTS", B, B], b":2\r\n", Ordinary),
                (
                    &[b"SET", C, VALUE],
                    if finite { MEMORY } else { OK },
                    if finite { Rejected } else { Ordinary },
                ),
                (&[b"GET", A], if sampled { NIL } else { BULK }, Ordinary),
                (&[b"GET", C], if finite { NIL } else { BULK }, Ordinary),
                (&[b"DBSIZE"], size, Ordinary),
            ],
        )
        .await;
    time.set(2001);
    count
        .pipeline(
            &mut client,
            &[
                (&[b"TTL", B], b":-2\r\n", Ordinary),
                (&[b"GET", B], NIL, Ordinary),
                (&[b"EXISTS", B, B], b":0\r\n", Ordinary),
                (
                    &[b"SET", D, VALUE],
                    if sampled {
                        OK
                    } else if finite {
                        MEMORY
                    } else {
                        ENTRY
                    },
                    if sampled { Ordinary } else { Rejected },
                ),
                (&[b"GET", C], if finite { NIL } else { BULK }, Ordinary),
                (&[b"DEL", B, B], b":0\r\n", Ordinary),
                (
                    &[b"DEL", A, A],
                    if sampled { b":0\r\n" } else { b":1\r\n" },
                    Ordinary,
                ),
            ],
        )
        .await;
    if !sampled {
        count
            .pipeline(&mut client, &[(&[b"SET", D, VALUE], OK, Ordinary)])
            .await;
    }
    count
        .pipeline(
            &mut client,
            &[
                (&[b"EXPIRE", D, b"1"], b":1\r\n", Ordinary),
                (&[b"TTL", D], b":1\r\n", Ordinary),
                (
                    &[b"DBSIZE"],
                    if finite { b":1\r\n" } else { b":2\r\n" },
                    Ordinary,
                ),
            ],
        )
        .await;

    let mut peer = TcpStream::connect(address).await.unwrap();
    if required {
        count
            .pipeline(&mut peer, &[(&[b"AUTH", &[b'a'; 64]], OK, Login)])
            .await;
    }
    // A valid prefix is dispatched, but the complete malformed frame is
    // terminal, including the following syntactically valid overwrite.
    client
        .write_all(
            &[
                wire(&[b"PING"]),
                b"*1\r\n$1\r\nx\r!".to_vec(),
                wire(&[b"SET", D, b"bad"]),
            ]
            .concat(),
        )
        .await
        .unwrap();
    exact(&mut client, b"+PONG\r\n-ERR protocol error\r\n").await;
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
    count.frames += 1;
    count.responses += 2;
    count.ordinary += 1;
    count
        .pipeline(
            &mut peer,
            &[
                (&[b"GET", D], BULK, Ordinary),
                (&[b"GET", A], NIL, Ordinary),
                (&[b"GET", B], NIL, Ordinary),
                (&[b"GET", C], if finite { NIL } else { BULK }, Ordinary),
                (&[b"GET", b"denied"], NIL, Ordinary),
                (&[b"GET", b"oversize"], NIL, Ordinary),
                (&[b"EXISTS", D, D], b":2\r\n", Ordinary),
                (
                    &[b"DBSIZE"],
                    if finite { b":1\r\n" } else { b":2\r\n" },
                    Ordinary,
                ),
                (&[b"QUIT"], OK, Local),
            ],
        )
        .await;
    assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
    count
}

fn config() -> ServerConfig {
    ServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        storage_shards: ShardCount::new(1).unwrap(),
        storage_limits: LIMITS,
        ..Default::default()
    }
}

fn security(required: bool) -> SecurityPolicy {
    if required {
        SecurityPolicy::synthetic()
    } else {
        SecurityPolicy::default()
    }
}

fn workload(
    listener: &BoundListener,
    required: bool,
    pressure: Pressure,
    time: Arc<Manual>,
) -> tokio::task::JoinHandle<Counts> {
    let address = listener.test_endpoint();
    tokio::spawn(async move {
        timeout(WAIT, scenario(address, required, pressure, time))
            .await
            .expect("integrated transcript deadline")
    })
}

#[tokio::test]
async fn m7g_shared_common_scenario() {
    for pressure in [Pressure::Unbounded, Pressure::Finite, Pressure::Sampled] {
        for required in [false, true] {
            eprintln!("R17 memory {pressure:?} required={required}");
            let time = Arc::new(Manual::default());
            time.set(1000);
            let store = Arc::new(storage_tests::integrated_store(
                LIMITS,
                pressure.policy(),
                time.clone(),
            ));
            let listener = BoundListener::bind(config(), security(required))
                .await
                .unwrap();
            let (stop, shutdown) = watch::channel(false);
            let task = workload(&listener, required, pressure, time.clone());
            let server = tokio::spawn(listener.run_memory(store.clone(), shutdown));
            let result = task.await;
            stop.send_replace(true);
            timeout(WAIT, server).await.unwrap().unwrap().unwrap();
            result
                .unwrap()
                .reconcile(store.metrics.as_ref().unwrap(), pressure, false);
            timeout(
                WAIT,
                storage_tests::integrated_snapshot(&store, 2001, &pressure.final_state()),
            )
            .await
            .unwrap();
            assert_eq!(
                store.metrics.as_ref().unwrap().get(Field::Phase),
                MetricPhase::Stopped as u64
            );
            eprintln!("R17 PASS memory {pressure:?} required={required}");
        }
    }
}

// Exact record bytes, including both CRCs, predecessor, time, length and
// sequence. The prologue's random database ID is the only input from disk.
fn expected_journal(tmp: &Temp, format: Format, pressure: Pressure) -> (Vec<u8>, u64, u32) {
    let actual = fs::read(tmp.0.join("data.aof")).unwrap();
    let mut expected = actual[..24].to_vec();
    assert_eq!(
        &expected[..4],
        if format == Format::V1 {
            b"FKA1"
        } else {
            b"FKA2"
        }
    );
    let mut previous = crc(&expected[..20]);
    assert_eq!(&expected[20..], &previous.to_be_bytes());
    let mut effects = vec![
        (1000, wire(&[b"SET", SCRATCH, &[0; 30]])),
        (1000, wire(&[b"DEL", SCRATCH])),
        (1000, wire(&[b"SET", A, VALUE])),
        (1000, wire(&[b"SET", B, b""])),
        (1000, wire(&[b"SET", B, VALUE])),
        (1000, wire(&[b"PEXPIREAT", B, b"2000"])),
    ];
    match pressure {
        Pressure::Sampled => effects.push((2000, wire(&[b"EVICTSET", A, C, VALUE]))),
        Pressure::Unbounded => effects.push((2000, wire(&[b"SET", C, VALUE]))),
        Pressure::Finite => {}
    }
    if pressure != Pressure::Sampled {
        effects.push((2001, wire(&[b"DEL", A])));
    }
    effects.extend([
        (2001, wire(&[b"SET", D, VALUE])),
        (2001, wire(&[b"PEXPIREAT", D, b"3001"])),
    ]);
    for (i, (time, payload)) in effects.iter().enumerate() {
        let record = raw_record(format, i as u64 + 1, *time, previous, payload);
        previous = crc(&record[..record.len() - 4]);
        expected.extend(record);
    }
    assert_eq!(actual, expected);
    (expected, effects.len() as u64, previous)
}

fn expected_marker(
    format: Format,
    log: &[u8],
    sequence: u64,
    checksum: u32,
    floor: u64,
) -> Vec<u8> {
    let mut expected = if format == Format::V1 {
        b"FKM1".to_vec()
    } else {
        b"FKM2".to_vec()
    };
    expected.extend(&log[4..20]);
    expected.extend(floor.to_be_bytes());
    expected.extend(sequence.to_be_bytes());
    expected.extend((if sequence == 0 { 24 } else { log.len() as u64 }).to_be_bytes());
    expected.extend(
        (if sequence == 0 {
            crc(&log[..20])
        } else {
            checksum
        })
        .to_be_bytes(),
    );
    expected.extend(crc(&expected).to_be_bytes());
    expected
}

struct CaseFixture(Temp);

impl Drop for CaseFixture {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.preserve();
        }
    }
}

async fn persistent_case(format: Format, policy: Durability, pressure: Pressure, required: bool) {
    eprintln!("R17 {format:?} {policy:?} {pressure:?} required={required}");
    let fixture = CaseFixture(Temp::new());
    let tmp = &fixture.0;
    let time = Arc::new(Manual::default());
    time.set(1000);
    let settings = PersistenceConfig {
        directory: tmp.0.clone(),
        mode: Initialize,
        policy,
        format,
        memory: pressure.policy(),
    };
    let options = ReplayOptions {
        format,
        limits: LIMITS,
        shards: ShardCount::new(1).unwrap(),
        policy: pressure.policy(),
    };
    let queue = Queue::observed(&settings).unwrap();
    let m = queue.metrics.as_ref().unwrap().clone();
    let trace = trace_readiness(
        &queue,
        format!("R17 {format:?} {policy:?} {pressure:?} required={required}"),
    );
    let (ready, receive) = oneshot::channel();
    let (close_state, closed) = oneshot::channel();
    let mut owner = {
        let queue = queue.clone();
        let time = time.clone();
        let observer = queue.clone();
        tokio::task::spawn_blocking(move || {
            queue.supervise_open(
                || {
                    // Freeze scheduled maintenance and everysec's due barrier. The
                    // healthy drain must cover everysec's dirty prefix itself.
                    NOW.set(Some(Instant::now()));
                    let mut db = FileOwner::open_with_metrics(
                        &settings.directory,
                        Initialize,
                        policy,
                        options,
                        time,
                        Some(Box::new(move || observer.progress())),
                        queue.metrics.clone(),
                    )?;
                    integrated_script(&mut db, close_state);
                    Ok(db)
                },
                ready,
            )
        })
    };
    require_readiness(receive, &trace, &queue, tmp, &mut owner).await;
    let listener = match BoundListener::bind(config(), security(required)).await {
        Ok(listener) => listener,
        Err(error) => {
            queue.drain();
            timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
            panic!("integrated listener bind failed: {error}");
        }
    };
    let task = workload(&listener, required, pressure, time.clone());
    let server = tokio::spawn(listener.run_persistent(queue.clone()));
    let result = task.await;
    if result.is_err() {
        tmp.preserve();
    }
    // Check the live marker before drain. All actual turns have returned.
    // Keep cleanup outside the assertion task so failures cannot strand the owner.
    let before = fs::read(tmp.0.join("data.meta"));
    queue.drain();
    timeout(WAIT, server).await.unwrap().unwrap().unwrap();
    timeout(WAIT, owner).await.unwrap().unwrap().unwrap();
    let count = result.unwrap();
    assert_eq!(queue.slots.available_permits(), CAPACITY);
    count.reconcile(&m, pressure, true);
    let (residents, sampler) = timeout(WAIT, closed).await.unwrap().unwrap();
    assert_eq!(residents, pressure.final_state());
    assert_eq!(sampler, (pressure == Pressure::Sampled).then_some((4, 8)));
    let (log, sequence, checksum) = expected_journal(tmp, format, pressure);
    let covered = if policy == Never { 0 } else { sequence };
    assert_eq!(
        fs::read(tmp.0.join("data.meta")).unwrap(),
        expected_marker(format, &log, covered, checksum, 2001)
    );
    assert_eq!(
        before.unwrap(),
        expected_marker(
            format,
            &log,
            if policy == Always { sequence } else { 0 },
            checksum,
            2001
        )
    );
    for (field, expected) in [
        (AofAppendedSequence, sequence),
        (AofAppliedSequence, sequence),
        (AofAppendsTotal, sequence),
        (AofSynchronizedSequence, covered),
        (AofDirtyRecords, sequence - covered),
        (AofEndBytes, log.len() as u64),
        (
            AofBarriersTotal,
            2 + match policy {
                Always => sequence,
                Everysec => 1,
                Never => 0,
            },
        ),
        (AofReplayedRecordsTotal, 0),
        (OwnerPhase, MetricPhase::Stopped as u64),
    ] {
        assert_eq!(m.get(field), expected, "{field:?}");
    }
    for now in [3001, 3002] {
        time.set(now);
        let recovered = Arc::new(Metrics::persistent(format, policy));
        let mut db = FileOwner::open_with_metrics(
            &tmp.0,
            Reopen,
            policy,
            options,
            time.clone(),
            None,
            Some(recovered.clone()),
        )
        .unwrap();
        let mut expected = pressure.final_state();
        if now == 3002 {
            expected.remove(D);
        }
        assert_eq!(integrated_snapshot(&mut db), expected);
        assert_eq!(db.dbsize().unwrap(), expected.len());
        assert_eq!(
            db.ttl(D).unwrap(),
            if now == 3001 {
                crate::storage::Ttl::RemainingMillis(0)
            } else {
                crate::storage::Ttl::Missing
            }
        );
        assert_eq!(recovered.get(AofReplayedRecordsTotal), sequence);
        assert_eq!(recovered.get(AofSynchronizedSequence), sequence);
        assert_eq!(recovered.get(AofAppendsTotal), 0);
        assert_eq!(recovered.get(AofDirtyRecords), 0);
        assert_eq!(recovered.get(AofBarriersTotal), 1);
        let payload: usize = expected.iter().map(|(k, (v, _))| k.len() + v.len()).sum();
        assert_eq!(recovered.get(ResidentEntries), expected.len() as u64);
        assert_eq!(recovered.get(ResidentPayloadBytes), payload as u64);
        assert_eq!(
            recovered.get(ResidentChargeBytes),
            (payload + 256 * expected.len()) as u64
        );
        assert_eq!(recovered.get(AofAppendedSequence), sequence);
        assert_eq!(recovered.get(AofAppliedSequence), sequence);
        assert_eq!(recovered.get(AofEndBytes), log.len() as u64);
        assert_eq!(recovered.get(ExpiredRemovedTotal), 0);
        assert_eq!(recovered.get(EvictedLiveTotal), 0);
        db.close().unwrap();
        assert_eq!(
            fs::read(tmp.0.join("data.meta")).unwrap(),
            expected_marker(format, &log, sequence, checksum, now)
        );
        assert_eq!(fs::read(tmp.0.join("data.aof")).unwrap(), log);
    }
    let path = tmp.0.clone();
    drop(fixture);
    assert!(!path.exists(), "fixture cleanup failed: {}", path.display());
    eprintln!("R17 PASS {format:?} {policy:?} {pressure:?} required={required}");
}

#[tokio::test]
async fn m7g_format_one_common_scenario() {
    for policy in [Always, Everysec, Never] {
        for pressure in [Pressure::Unbounded, Pressure::Finite] {
            for required in [false, true] {
                persistent_case(Format::V1, policy, pressure, required).await;
            }
        }
    }
}

#[tokio::test]
async fn m7g_format_two_common_scenario() {
    for policy in [Always, Everysec, Never] {
        for pressure in [Pressure::Unbounded, Pressure::Finite, Pressure::Sampled] {
            for required in [false, true] {
                persistent_case(Format::V2, policy, pressure, required).await;
            }
        }
    }
}
