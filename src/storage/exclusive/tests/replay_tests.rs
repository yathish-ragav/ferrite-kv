use super::*;
use crate::persistence::{CodecError, validate_replay};
use Effect::{Del, PexpireAt, Set};
use std::io::{self, Read};

fn history() -> Log {
    let mut log = Log::new();
    log.push(
        0,
        &Set {
            key: b"a",
            value: b"v",
        },
    );
    log.metadata.synchronized_sequence = log.sequence;
    log.metadata.synchronized_end = log.bytes.len() as u64;
    log.metadata.synchronized_crc = log.crc;
    log.push(
        1000,
        &PexpireAt {
            key: b"a",
            deadline: 3000,
        },
    );
    log
}

#[test]
fn renewal_at_equality_survives_restart_between_deadlines_and_rollback() {
    let mut log = history();
    log.push(
        3000,
        &PexpireAt {
            key: b"a",
            deadline: 5000,
        },
    );
    for (saved, raw, effective, expected) in [
        (3000, 4000, 4000, Ttl::RemainingMillis(1000)),
        (5000, 100, 5000, Ttl::RemainingMillis(0)),
        (5001, 1, 5001, Ttl::Missing),
        (3000, u64::MAX, u64::MAX, Ttl::Missing),
    ] {
        log.metadata.floor = saved;
        let clock = Arc::new(Manual::default());
        clock.set(raw);
        let mut db = log
            .recover(StorageLimits::default(), 3, clock.clone())
            .unwrap();
        assert_eq!(clock.reads.load(SeqCst), 1);
        assert_eq!(db.floor(), effective);
        clock.set(0);
        assert_eq!(ready(db.store.ttl(b"a")), expected);
        assert_eq!(
            snapshot(&mut db).len(),
            usize::from(expected != Ttl::Missing)
        );
    }
    log.push(
        4000,
        &Set {
            key: b"a",
            value: b"new",
        },
    );
    let mut db = log
        .recover(StorageLimits::default(), 1, Arc::new(Manual::default()))
        .unwrap();
    assert_eq!(snapshot(&mut db)[b"a".as_slice()], (b"new".to_vec(), None));
    log.push(5001, &Del(vec![b"a"]));
    let mut db = log
        .recover(StorageLimits::default(), 64, Arc::new(Manual::default()))
        .unwrap();
    assert!(snapshot(&mut db).is_empty());
}

#[test]
fn semantic_failure_keeps_previous_boundary_and_never_reads_later_records() {
    for (time, effect) in [
        (3000, Del(vec![b"a", b"missing"])),
        (3001, Del(vec![b"a"])),
        (
            3001,
            PexpireAt {
                key: b"a",
                deadline: 4001,
            },
        ),
        (
            2000,
            PexpireAt {
                key: b"missing",
                deadline: 3000,
            },
        ),
    ] {
        let mut log = history();
        let previous = log.bytes.len();
        log.push(time, &effect);
        let stop = log.bytes.len();
        log.push(
            time,
            &Set {
                key: b"a",
                value: b"later",
            },
        );
        let mut input = log.bytes.as_slice();
        let clock = Arc::new(Manual::default());
        let error = replay(
            &mut input,
            log.bytes.len() as u64,
            &log.metadata.encode().unwrap(),
            StorageLimits::default(),
            ShardCount::default(),
            clock.clone(),
        )
        .err()
        .unwrap();
        assert_eq!(error.kind, ReplayFailure::InvalidHistory);
        let prefix = error.last_valid.unwrap();
        assert_eq!((prefix.sequence, prefix.end_offset), (2, previous as u64));
        assert_eq!(input.len(), log.bytes.len() - stop);
        assert_eq!(clock.reads.load(SeqCst), 0);
    }
}

#[test]
fn no_state_from_a_tail_corruption_reservation_error_or_failed_final_sample() {
    let clock = Arc::new(Manual::default());
    clock.failed.store(true, SeqCst);
    for mut log in [Log::new(), history()] {
        let failure = |log: &Log| {
            log.recover(StorageLimits::default(), 1, clock.clone())
                .err()
                .unwrap()
                .kind
        };
        assert_eq!(failure(&log), ReplayFailure::ClockUnavailable);
        let reads = clock.reads.load(SeqCst);
        log.bytes.extend_from_slice(b"FK");
        assert_eq!(failure(&log), ReplayFailure::IncompleteTail);
        log.bytes.push(b'X');
        assert_eq!(failure(&log), ReplayFailure::Codec(CodecError::Magic));
        assert_eq!(clock.reads.load(SeqCst), reads);
    }
    let mut log = history();
    FAIL.set(Some("value"));
    let err = log
        .recover(StorageLimits::default(), 1, clock.clone())
        .err()
        .unwrap();
    assert_eq!(
        err.kind,
        ReplayFailure::Storage(StorageError::ReservationFailed)
    );
    assert_eq!(err.last_valid.unwrap().sequence, 0);
    *log.bytes.last_mut().unwrap() ^= 1;
    let err = log
        .recover(StorageLimits::default(), 1, clock)
        .err()
        .unwrap();
    assert_eq!(err.kind, ReplayFailure::Codec(CodecError::Checksum));
    assert_eq!(err.last_valid.unwrap().sequence, 1);
}

#[test]
fn pressure_sweeps_only_strictly_expired_versions_at_record_time() {
    for limits in [
        StorageLimits {
            max_entries: 1,
            max_payload_bytes: 10,
        },
        StorageLimits {
            max_entries: 3,
            max_payload_bytes: 2,
        },
    ] {
        for time in [2999, 3000, 3001] {
            let mut log = history();
            log.push(
                time,
                &Set {
                    key: b"b",
                    value: b"2",
                },
            );
            log.push(time, &Del(vec![b"b"]));
            log.metadata.floor = 9999;
            let clock = Arc::new(Manual::default());
            let result = log.recover(limits, 3, clock.clone());
            if time <= 3000 {
                let error = result.err().unwrap();
                let limit = if limits.max_entries == 1 {
                    StorageError::EntryLimitExceeded
                } else {
                    StorageError::PayloadLimitExceeded
                };
                assert_eq!(error.kind, ReplayFailure::Storage(limit));
                assert_eq!(error.last_valid.unwrap().sequence, 2);
                assert_eq!(clock.reads.load(SeqCst), 0);
            } else {
                assert!(snapshot(&mut result.unwrap()).is_empty());
            }
        }
    }
    // Both old charges disappear. A replacement becomes an insertion.
    let mut log = history();
    log.push(
        1000,
        &Set {
            key: b"b",
            value: b"x",
        },
    );
    log.push(
        1000,
        &PexpireAt {
            key: b"b",
            deadline: 2000,
        },
    );
    log.push(
        3001,
        &Set {
            key: b"a",
            value: b"xyz",
        },
    );
    let mut db = log
        .recover(
            StorageLimits {
                max_entries: 2,
                max_payload_bytes: 4,
            },
            1,
            Arc::new(Manual::default()),
        )
        .unwrap();
    assert_eq!(snapshot(&mut db)[b"a".as_slice()], (b"xyz".to_vec(), None));
    assert_eq!(db.totals(), (1, 4, 0));
}

// Generate a history without storing it, including in the test reader.
struct Stream {
    pending: io::Cursor<Vec<u8>>,
    sequence: u64,
    crc: u32,
}

impl Stream {
    fn new() -> Self {
        let log = Log::new();
        Self {
            pending: io::Cursor::new(log.bytes),
            sequence: 0,
            crc: log.crc,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.position() == self.pending.get_ref().len() as u64 {
            if self.sequence == 4096 {
                return Ok(0);
            }
            let version = self.sequence / 2;
            let time = version * 1001;
            let key = version.to_be_bytes();
            let effect = if self.sequence.is_multiple_of(2) {
                Set {
                    key: &key,
                    value: b"v",
                }
            } else {
                PexpireAt {
                    key: &key,
                    deadline: time as i64 + 1000,
                }
            };
            self.sequence += 1;
            let record = encode_record(self.sequence, time, self.crc, &effect).unwrap();
            self.crc = decode_record(&record).unwrap().checksum;
            self.pending = io::Cursor::new(record);
        }
        let n = buf.len().min(7);
        self.pending.read(&mut buf[..n])
    }
}

#[test]
fn fragmented_stream_of_thousands_of_versions_fits_one_slot() {
    let extent = io::copy(&mut Stream::new(), &mut io::sink()).unwrap();
    let mut metadata = Log::new().metadata;
    metadata.floor = u64::MAX;
    let report = validate_replay(
        Stream::new(),
        extent,
        &metadata.encode().unwrap(),
        StorageLimits {
            max_entries: 1,
            max_payload_bytes: 9,
        },
        ShardCount::new(64).unwrap(),
    )
    .unwrap();
    assert_eq!(report.prefix.sequence, 4096);
    assert_eq!(report.prefix.end_offset, extent);
    assert_eq!(report.floor, u64::MAX);
    assert_eq!(
        (report.residents, report.payload_bytes, report.volatile),
        (0, 0, 0)
    );
}
