use super::*;
use crate::{
    persistence::{
        Format, VersionedEffect, decode_record_versioned, encode_effect_versioned,
        encode_record_versioned,
        replay::{ReplayOptions, replay_versioned},
    },
    storage::{MemoryPolicy, Stamp},
};

const V2: Format = Format::V2;

fn sampled(entries: usize, payload: usize, ceiling: usize) -> (Exclusive, Arc<Manual>) {
    let clock = Arc::new(Manual::default());
    let db = Exclusive::with_memory_policy(
        StorageLimits {
            max_entries: entries,
            max_payload_bytes: payload,
        },
        ShardCount::new(1).unwrap(),
        clock.clone(),
        MemoryPolicy::sampled_lru(ceiling).unwrap(),
        false,
    )
    .unwrap();
    (db, clock)
}

#[test]
fn m6d_private_single_use_effect_freezes_time_and_filters_expired_victims() {
    for time in [999, 1000, 1001] {
        let (mut db, clock) = sampled(4, 8, 2000);
        for key in [b"a", b"b", b"c", b"d"] {
            let mut prepared = db.prepare_composite(key, b"v", None).unwrap();
            assert_eq!(
                prepared.effect(),
                VersionedEffect::Legacy(Effect::Set { key, value: b"v" })
            );
            prepared.apply();
        }
        db.prepare_expire(b"a", 1).unwrap().apply();
        db.prepare_expire(b"b", 1).unwrap().apply();
        clock.set(time);
        let before = snapshot(&mut db);
        let mut prepared = db.prepare_composite(b"z", b"1234567", None).unwrap();
        assert_eq!(prepared.time(), time);
        let actual = prepared.effect();
        if time <= 1000 {
            assert_eq!(
                actual,
                VersionedEffect::EvictSet {
                    victims: vec![b"c", b"d", b"a", b"b"],
                    key: b"z",
                    value: b"1234567"
                }
            );
            assert_eq!(encode_effect_versioned(V2, &actual, time).unwrap(), b"*7\r\n$8\r\nEVICTSET\r\n$1\r\nc\r\n$1\r\nd\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nz\r\n$7\r\n1234567\r\n");
        } else {
            assert_eq!(
                actual,
                VersionedEffect::EvictSet {
                    victims: vec![b"c", b"d"],
                    key: b"z",
                    value: b"1234567"
                }
            );
        }
        drop(actual);
        drop(prepared);
        assert_eq!(snapshot(&mut db), before);
        let mut prepared = db.prepare_composite(b"z", b"1234567", None).unwrap();
        let effect = prepared.effect();
        let _ = encode_effect_versioned(V2, &effect, time).unwrap();
        drop(effect);
        clock.set(2000);
        let reads = clock.reads.load(SeqCst);
        prepared.apply();
        assert_eq!(clock.reads.load(SeqCst), reads);
        assert_eq!(
            snapshot(&mut db),
            BTreeMap::from([(b"z".to_vec(), (b"1234567".to_vec(), None))])
        );
    }

    let (mut db, clock) = sampled(1, 10, 1000);
    db.prepare_composite(b"a", b"v", None).unwrap().apply();
    db.prepare_expire(b"a", 1).unwrap().apply();
    clock.set(1001);
    let mut prepared = db.prepare_composite(b"b", b"v", None).unwrap();
    assert_eq!(
        prepared.effect(),
        VersionedEffect::Legacy(Effect::Set {
            key: b"b",
            value: b"v"
        })
    );
    prepared.apply();
    assert_eq!(snapshot(&mut db).len(), 1);
}

#[test]
fn m6d_private_all_preparation_failures_leave_victims_and_sampler_unchanged() {
    let (mut db, _) = sampled(2, 10, 1000);
    db.prepare_composite(b"a", b"v", None).unwrap().apply();
    db.prepare_composite(b"b", b"v", None).unwrap().apply();
    db.prepare_expire(b"a", 1).unwrap().apply();
    let before = snapshot(&mut db);
    let index = db.store.shards[0].state.get_mut().index.as_ref().unwrap();
    let nonce = index.sampler.nonce;
    let stamp = index.clock;
    let keys = index.keys.clone();
    for stage in [
        "bucket",
        "index",
        "key",
        "index_handle",
        "value",
        "victim_effect",
    ] {
        FAIL.set(Some(stage));
        assert!(matches!(
            db.prepare_composite(b"c", b"v", None),
            Err(PrepareError::Storage(StorageError::ReservationFailed))
        ));
        assert_eq!(snapshot(&mut db), before);
        let index = db.store.shards[0].state.get_mut().index.as_ref().unwrap();
        assert_eq!(
            (index.sampler.nonce, index.clock, &index.keys),
            (nonce, stamp, &keys)
        );
    }
    FAIL.set(Some("value"));
    assert!(matches!(
        db.prepare_composite(b"a", b"123456789", None),
        Err(PrepareError::Storage(StorageError::ReservationFailed))
    ));
    assert_eq!(snapshot(&mut db), before);

    let (mut db, _) = owner(3, 4, 100);
    db.prepare_set(b"a", b"v").unwrap().apply();
    let before = snapshot(&mut db);
    FAIL.set(Some("victim_handle"));
    assert!(matches!(
        db.prepare_composite(b"b", b"v", Some(&[b"a"])),
        Err(PrepareError::Storage(StorageError::ReservationFailed))
    ));
    assert_eq!(snapshot(&mut db), before);
}

struct VersionedLog {
    bytes: Vec<u8>,
    meta: Metadata,
    seq: u64,
    crc: u32,
}

impl VersionedLog {
    fn new() -> Self {
        let prologue = Prologue {
            database_id: [42; 16],
        };
        Self {
            bytes: prologue.encode_versioned(V2).to_vec(),
            meta: Metadata::initial_versioned(V2, prologue),
            seq: 0,
            crc: prologue.checksum_versioned(V2),
        }
    }

    fn push(&mut self, time: u64, effect: &VersionedEffect<'_>) {
        self.seq += 1;
        let record = encode_record_versioned(V2, self.seq, time, self.crc, effect).unwrap();
        self.crc = decode_record_versioned(V2, &record).unwrap().checksum;
        self.bytes.extend(record);
        self.meta.floor = self.meta.floor.max(time);
    }

    fn set(&mut self, time: u64, key: &[u8], value: &[u8]) {
        self.push(time, &VersionedEffect::Legacy(Effect::Set { key, value }));
    }

    fn expire(&mut self, time: u64, key: &[u8], deadline: i64) {
        self.push(
            time,
            &VersionedEffect::Legacy(Effect::PexpireAt { key, deadline }),
        );
    }

    fn evict(&mut self, time: u64, victims: Vec<&[u8]>, key: &[u8], value: &[u8]) {
        self.push(
            time,
            &VersionedEffect::EvictSet {
                victims,
                key,
                value,
            },
        );
    }

    fn recover(
        &self,
        shards: usize,
        limits: StorageLimits,
        policy: MemoryPolicy,
        clock: Arc<Manual>,
    ) -> Result<Exclusive, crate::persistence::ReplayError> {
        let (db, prefix) = replay_versioned(
            self.bytes.as_slice(),
            self.bytes.len() as u64,
            &self.meta.encode_versioned(V2).unwrap(),
            ReplayOptions {
                format: V2,
                limits,
                shards: ShardCount::new(shards).unwrap(),
                policy,
            },
            clock,
        )?;
        assert_eq!(
            (prefix.sequence, prefix.end_offset, prefix.checksum),
            (self.seq, self.bytes.len() as u64, self.crc)
        );
        Ok(db)
    }
}

#[test]
fn m6d_semantic_replay_model_changes_topology_policy_and_limits() {
    // A dead resident can be reclaimed to admit a historical composite;
    // the recorded equality victim must still be present and live.
    let mut log = VersionedLog::new();
    log.set(0, b"dead", b"v");
    log.expire(0, b"dead", 1000);
    log.set(0, b"equal", b"v");
    log.expire(1, b"equal", 1001);
    log.set(1, b"target", b"v");
    log.expire(1, b"target", 1001);
    log.evict(1001, vec![b"equal"], b"target", b"new");
    log.set(1001, b"other", b"v");
    let mut model = BTreeMap::from([
        (b"target".to_vec(), (b"new".to_vec(), None)),
        (b"other".to_vec(), (b"v".to_vec(), None)),
    ]);
    // Generate many explicit live victim/target transitions with no
    // dependence on recency or current pressure.
    for i in 0..100u8 {
        let previous = if i == 0 {
            b"other".as_slice()
        } else {
            &[i - 1]
        };
        log.evict(1002 + u64::from(i), vec![previous], &[i], &[255 - i]);
        model.remove(previous);
        model.insert(vec![i], (vec![255 - i], None));
    }
    log.set(1150, b"target", b"replacement");
    model.get_mut(b"target".as_slice()).unwrap().0 = b"replacement".to_vec();
    log.set(1151, b"remove", b"v");
    log.push(1152, &VersionedEffect::Legacy(Effect::Del(vec![b"remove"])));
    log.expire(1200, b"target", 2200);
    model.get_mut(b"target".as_slice()).unwrap().1 = Some(2200);
    for shards in [1, 3, 16, 64] {
        for ceiling in [800, 4000] {
            for policy in [
                MemoryPolicy::noeviction(Some(ceiling)).unwrap(),
                MemoryPolicy::sampled_lru(ceiling).unwrap(),
            ] {
                for _ in 0..2 {
                    let clock = Arc::new(Manual::default());
                    clock.set(2200);
                    let mut db = log
                        .recover(shards, StorageLimits::default(), policy, clock)
                        .unwrap();
                    assert_eq!(snapshot(&mut db), model);
                    for shard in &mut db.store.shards {
                        let state = shard.state.get_mut();
                        assert_eq!(state.index.is_some(), policy.eviction);
                        assert!(
                            state
                                .entries
                                .values()
                                .all(|entry| entry.stamp == Stamp::default())
                        );
                        if let Some(index) = &state.index {
                            assert_eq!(index.clock, Stamp::default());
                            assert_eq!(index.sampler.nonce, 0);
                        }
                    }
                }
            }
        }
    }
    let clock = Arc::new(Manual::default());
    clock.set(2201);
    let mut db = log
        .recover(
            3,
            StorageLimits::default(),
            MemoryPolicy::noeviction(None).unwrap(),
            clock,
        )
        .unwrap();
    model.remove(b"target".as_slice());
    assert_eq!(snapshot(&mut db), model);
    let clock = Arc::new(Manual::default());
    let error = log
        .recover(
            1,
            StorageLimits {
                max_entries: 2,
                max_payload_bytes: 100,
            },
            MemoryPolicy::noeviction(None).unwrap(),
            clock,
        )
        .err()
        .unwrap();
    assert_eq!(
        error.kind,
        ReplayFailure::Storage(StorageError::EntryLimitExceeded)
    );
}

#[test]
fn m6d_replay_rejects_invalid_victims_incomplete_tail_and_restart_failures() {
    for (victim, time) in [(b"missing".as_slice(), 1000), (b"a".as_slice(), 1001)] {
        let mut log = VersionedLog::new();
        log.set(0, b"a", b"v");
        log.expire(0, b"a", 1000);
        log.evict(time, vec![victim], b"b", b"v");
        let error = log
            .recover(
                3,
                StorageLimits::default(),
                MemoryPolicy::noeviction(None).unwrap(),
                Arc::new(Manual::default()),
            )
            .err()
            .unwrap();
        assert_eq!(error.kind, ReplayFailure::InvalidHistory);
        assert_eq!(error.last_valid.unwrap().sequence, 2);
    }
    let mut log = VersionedLog::new();
    log.set(0, b"a", b"v");
    log.expire(0, b"a", 1000);
    log.evict(1000, vec![b"a"], b"b", b"v");
    let policy = MemoryPolicy::sampled_lru(1000).unwrap();
    let clock = Arc::new(Manual::default());
    clock.failed.store(true, SeqCst);
    assert_eq!(
        log.recover(1, StorageLimits::default(), policy, clock)
            .err()
            .unwrap()
            .kind,
        ReplayFailure::ClockUnavailable
    );
    FAIL.set(Some("rebuild_index"));
    assert_eq!(
        log.recover(
            1,
            StorageLimits::default(),
            policy,
            Arc::new(Manual::default())
        )
        .err()
        .unwrap()
        .kind,
        ReplayFailure::Storage(StorageError::ReservationFailed)
    );
    log.bytes.pop();
    assert_eq!(
        log.recover(
            1,
            StorageLimits::default(),
            policy,
            Arc::new(Manual::default())
        )
        .err()
        .unwrap()
        .kind,
        ReplayFailure::IncompleteTail
    );
}

#[test]
fn m6d_historical_pressure_sweep_recomputes_expired_target_and_keeps_equality() {
    for time in [1000, 1001] {
        let mut log = VersionedLog::new();
        log.set(0, b"a", b"12345");
        log.expire(0, b"a", 1000);
        log.set(0, b"b", b"v");
        log.set(0, b"c", b"12345");
        log.expire(0, b"c", 1000);
        log.evict(time, vec![b"b"], b"a", b"123456789");
        let result = log.recover(
            3,
            StorageLimits {
                max_entries: 3,
                max_payload_bytes: 14,
            },
            MemoryPolicy::noeviction(None).unwrap(),
            Arc::new(Manual::default()),
        );
        if time == 1000 {
            assert_eq!(
                result.err().unwrap().kind,
                ReplayFailure::Storage(StorageError::PayloadLimitExceeded)
            );
        } else {
            let mut db = result.unwrap();
            assert_eq!(
                snapshot(&mut db),
                BTreeMap::from([(b"a".to_vec(), (b"123456789".to_vec(), None))])
            );
        }
    }
}

#[test]
fn m6d_versioned_legacy_replay_ceiling_saved_floor_and_no_historical_clock_reads() {
    let mut log = Log::new();
    log.push(
        0,
        &Effect::Set {
            key: b"a",
            value: b"v",
        },
    );
    log.push(
        0,
        &Effect::PexpireAt {
            key: b"a",
            deadline: 1000,
        },
    );
    log.push(
        1001,
        &Effect::Set {
            key: b"b",
            value: b"v",
        },
    );
    log.push(
        1001,
        &Effect::PexpireAt {
            key: b"b",
            deadline: 2001,
        },
    );
    // The saved floor is newer than the final record, and the source clock
    // has rolled back. b must be filtered only after all history validates.
    log.metadata.floor = 2002;
    let metadata = log.metadata.encode().unwrap();
    let policy = MemoryPolicy::noeviction(Some(258)).unwrap();
    let clock = Arc::new(Manual::default());
    let (mut db, _) = replay_versioned(
        log.bytes.as_slice(),
        log.bytes.len() as u64,
        &metadata,
        ReplayOptions {
            format: Format::V1,
            limits: StorageLimits::default(),
            shards: ShardCount::new(3).unwrap(),
            policy,
        },
        clock.clone(),
    )
    .unwrap();
    assert_eq!(clock.reads.load(SeqCst), 1);
    assert_eq!(db.floor(), 2002);
    assert!(snapshot(&mut db).is_empty());
    let report = crate::persistence::validate_replay_versioned(
        Format::V1,
        log.bytes.as_slice(),
        log.bytes.len() as u64,
        &metadata,
        StorageLimits::default(),
        ShardCount::new(64).unwrap(),
        policy,
    )
    .unwrap();
    assert_eq!(
        (report.residents, report.payload_bytes, report.volatile),
        (0, 0, 0)
    );
}

#[test]
fn m6d_composite_replay_pressure_at_approximate_ceiling() {
    let mut log = VersionedLog::new();
    log.set(0, b"a", b"");
    log.set(0, b"b", b"");
    log.set(0, b"c", b"");
    log.expire(0, b"c", 1000);
    log.evict(1001, vec![b"a"], b"b", &[1; 300]);
    // Initial history fits at 771. The explicit removal frees one resident,
    // but keeping the dead c would exceed the configured approximate ceiling.
    for ceiling in [771, 2000] {
        let clock = Arc::new(Manual::default());
        let mut db = log
            .recover(
                16,
                StorageLimits::default(),
                MemoryPolicy::noeviction(Some(ceiling)).unwrap(),
                clock.clone(),
            )
            .unwrap();
        assert_eq!(clock.reads.load(SeqCst), 1);
        assert_eq!(
            snapshot(&mut db),
            BTreeMap::from([(b"b".to_vec(), (vec![1; 300], None))])
        );
    }
    let error = log
        .recover(
            1,
            StorageLimits::default(),
            MemoryPolicy::noeviction(Some(770)).unwrap(),
            Arc::new(Manual::default()),
        )
        .err()
        .unwrap();
    assert_eq!(
        error.kind,
        ReplayFailure::Storage(StorageError::MemoryLimitExceeded)
    );
}
