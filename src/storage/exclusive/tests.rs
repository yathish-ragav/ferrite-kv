use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
};

use super::*;
use crate::{
    persistence::{
        Metadata, Prologue, ReplayFailure, decode_record, encode_record, replay::replay,
    },
    storage::{Clock, Ttl},
};

mod composite;
mod memory;
mod model;
mod replay_tests;

thread_local! {
    static FAIL: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub(crate) fn fail_reservation(stage: &'static str) {
    FAIL.set(Some(stage));
}

pub(in crate::storage) fn reservation(stage: &str) -> Result<(), StorageError> {
    if FAIL.get() == Some(stage) {
        FAIL.set(None);
        return Err(StorageError::ReservationFailed);
    }
    Ok(())
}

#[derive(Default)]
struct Manual {
    now: AtomicU64,
    reads: AtomicUsize,
    failed: AtomicBool,
}

impl Manual {
    fn set(&self, time: u64) {
        self.now.store(time, SeqCst);
    }
}

impl Clock for Arc<Manual> {
    fn unix_ms(&self) -> Option<u64> {
        self.reads.fetch_add(1, SeqCst);
        (!self.failed.load(SeqCst)).then(|| self.now.load(SeqCst))
    }
}

fn owner(shards: usize, entries: usize, bytes: usize) -> (Exclusive, Arc<Manual>) {
    let clock = Arc::new(Manual::default());
    let db = Exclusive::new(
        StorageLimits {
            max_entries: entries,
            max_payload_bytes: bytes,
        },
        ShardCount::new(shards).unwrap(),
        clock.clone(),
    )
    .unwrap();
    (db, clock)
}

pub(crate) type Residents = BTreeMap<Vec<u8>, (Vec<u8>, Option<i64>)>;

/// Reconstruct the resident map without following links. Then independently
/// exhaust every ring and check both neighbors against the stored keys.
pub(crate) fn snapshot(db: &mut Exclusive) -> Residents {
    let mut actual = BTreeMap::new();
    let mut charge = 0u128;
    for (index, shard) in db.store.shards.iter().enumerate() {
        let state = shard.state.try_lock().unwrap();
        let mut volatile = BTreeSet::new();
        for (key, entry) in &state.entries {
            assert_eq!(db.store.shard_index(key), index);
            let deadline = entry.expiration.as_ref().map(|e| e.deadline);
            if deadline.is_some() {
                volatile.insert(key);
            }
            assert!(
                actual
                    .insert(key.to_vec(), (entry.value.to_vec(), deadline))
                    .is_none()
            );
        }
        assert_eq!(
            state.usage(),
            Accounting {
                entries: state.entries.len(),
                payload_bytes: state
                    .entries
                    .iter()
                    .map(|(key, entry)| key.len() + entry.value.len())
                    .sum(),
                volatile: volatile.len(),
            }
        );
        charge += state.usage().charge();
        assert!(state.valid_index());
        assert_eq!(state.volatile, volatile.len());
        assert_eq!(state.cursor.is_none(), volatile.is_empty());
        if let Some(head) = &state.cursor {
            let mut key = head;
            for _ in 0..state.volatile {
                assert!(volatile.remove(key));
                let (stored, entry) = state.entries.get_key_value(key).unwrap();
                assert_eq!(stored.as_ptr(), key.as_ptr());
                let e = entry.expiration.as_ref().unwrap();
                assert_eq!(
                    state.entries[&e.prev].expiration.as_ref().unwrap().next,
                    *key
                );
                assert_eq!(
                    state.entries[&e.next].expiration.as_ref().unwrap().prev,
                    *key
                );
                key = &e.next;
            }
            assert_eq!(key, head);
            assert!(volatile.is_empty());
        }
    }
    let bytes = actual.iter().map(|(k, (v, _))| k.len() + v.len()).sum();
    let volatile = actual.values().filter(|(_, d)| d.is_some()).count();
    assert_eq!(db.totals(), (actual.len(), bytes, volatile));
    assert_eq!(charge, db.store.accounting.get_mut().charge());
    assert_eq!(charge, bytes as u128 + 256 * actual.len() as u128);
    assert!(
        actual.len() <= db.store.limits.max_entries && bytes <= db.store.limits.max_payload_bytes
    );
    actual
}

struct Log {
    bytes: Vec<u8>,
    metadata: Metadata,
    sequence: u64,
    crc: u32,
}

impl Log {
    fn new() -> Self {
        let prologue = Prologue {
            database_id: [3; 16],
        };
        Self {
            bytes: prologue.encode().to_vec(),
            metadata: Metadata::initial(prologue),
            sequence: 0,
            crc: prologue.checksum(),
        }
    }

    fn push(&mut self, time: u64, effect: &Effect<'_>) {
        self.sequence += 1;
        let bytes = encode_record(self.sequence, time, self.crc, effect).unwrap();
        self.crc = decode_record(&bytes).unwrap().checksum;
        self.bytes.extend(bytes);
        self.metadata.floor = self.metadata.floor.max(time);
    }

    fn recover(
        &self,
        limits: StorageLimits,
        shards: usize,
        clock: Arc<Manual>,
    ) -> Result<Exclusive, crate::persistence::ReplayError> {
        let (db, prefix) = replay(
            self.bytes.as_slice(),
            self.bytes.len() as u64,
            &self.metadata.encode().unwrap(),
            limits,
            ShardCount::new(shards).unwrap(),
            clock,
        )?;
        assert_eq!(prefix.sequence, self.sequence);
        assert_eq!(prefix.end_offset, self.bytes.len() as u64);
        assert_eq!(prefix.checksum, self.crc);
        Ok(db)
    }
}

#[test]
fn failed_reservations_and_discarded_plans_preserve_residency_and_ring() {
    let (mut db, clock) = owner(1, 2, 6);
    db.prepare_set(b"a", b"v").unwrap().apply();
    let permanent = snapshot(&mut db);
    FAIL.set(Some("link"));
    assert!(matches!(
        db.prepare_expire(b"a", 1),
        Err(PrepareError::Storage(StorageError::ReservationFailed))
    ));
    assert_eq!(snapshot(&mut db), permanent);
    db.prepare_expire(b"a", 1).unwrap().apply();
    let before = snapshot(&mut db);
    for stage in ["bucket", "key", "value", "targets", "effect"] {
        FAIL.set(Some(stage));
        let result = match stage {
            "targets" | "effect" => db.prepare_del(&[b"a"], None),
            _ => db.prepare_set(b"b", b"z"),
        };
        assert!(matches!(
            result,
            Err(PrepareError::Storage(StorageError::ReservationFailed))
        ));
        drop(result);
        assert_eq!(snapshot(&mut db), before);
    }
    FAIL.set(Some("value"));
    assert!(matches!(
        db.prepare_set(b"a", b"123456"),
        Err(PrepareError::Storage(StorageError::PayloadLimitExceeded))
    ));
    assert!(matches!(
        db.prepare_set(b"a", b"x"),
        Err(PrepareError::Storage(StorageError::ReservationFailed))
    ));
    drop(db.prepare_set(b"b", b"z").unwrap());
    drop(db.prepare_set(b"a", b"z").unwrap());
    drop(db.prepare_expire(b"a", 5).unwrap());
    clock.set(1001);
    let reclaim = db.prepare_del(&[b"a"], None).unwrap();
    assert_eq!(reclaim.effect(), None);
    drop(reclaim);
    assert_eq!(db.floor(), 1001);
    assert_eq!(snapshot(&mut db), before);
    db.prepare_set(b"a", b"z").unwrap().apply();
    assert_eq!(db.totals(), (1, 2, 0));
}

// A quiescent private store must never queue a waiter.
fn ready<T>(future: impl Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("private store unexpectedly contended"),
    }
}

#[test]
fn dropped_reply_and_time_crossing_do_not_split_a_decided_renewal() {
    let (mut db, clock) = owner(1, 1, 4);
    db.prepare_set(b"k", b"old").unwrap().apply();
    let old = ready(db.store.get(b"k")).unwrap();
    db.prepare_expire(b"k", 1).unwrap().apply();
    clock.set(1000);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let plan = db.prepare_expire(b"k", 2).unwrap();
    drop(receiver);
    assert_eq!(plan.time(), 1000);
    let encoded = encode_record(1, plan.time(), 0, plan.effect().unwrap()).unwrap();
    assert_eq!(
        decode_record(&encoded).unwrap().effect,
        Effect::PexpireAt {
            key: b"k",
            deadline: 3000
        }
    );
    clock.set(3001);
    let reads = clock.reads.load(SeqCst);
    assert_eq!(sender.send(plan.apply()), Err(1));
    assert_eq!(clock.reads.load(SeqCst), reads);
    assert_eq!(snapshot(&mut db)[b"k".as_slice()].1, Some(3000));
    assert_eq!(ready(db.store.get(b"k")), None);
    db.prepare_set(b"k", b"new").unwrap().apply();
    assert_eq!(ready(db.store.ttl(b"k")), Ttl::Permanent);
    assert_eq!(old, b"old".as_slice());
}

#[test]
fn clock_and_arithmetic_failures_do_not_reclaim_or_emit() {
    let (mut db, clock) = owner(1, 1, 2);
    db.prepare_set(b"k", b"v").unwrap().apply();
    clock.set(807);
    let seconds = i64::MAX / 1000;
    assert!(matches!(
        db.prepare_expire(b"missing", seconds + 1),
        Err(PrepareError::Expire(ExpireError::OutOfRange))
    ));
    assert_eq!(clock.reads.load(SeqCst), 0);
    db.prepare_expire(b"k", seconds).unwrap().apply();
    let before = snapshot(&mut db);
    assert_eq!(before[b"k".as_slice()].1, Some(i64::MAX));
    clock.set(808);
    assert!(matches!(
        db.prepare_expire(b"missing", seconds),
        Err(PrepareError::Expire(ExpireError::OutOfRange))
    ));
    assert_eq!(db.floor(), 808);
    clock.failed.store(true, SeqCst);
    assert!(matches!(
        db.prepare_expire(b"k", 1),
        Err(PrepareError::Expire(ExpireError::ClockUnavailable))
    ));
    assert_eq!(snapshot(&mut db), before);
    let delete = db.prepare_expire(b"k", i64::MIN).unwrap();
    assert_eq!(delete.effect(), Some(&Effect::Del(vec![b"k"])));
    assert_eq!(delete.apply(), 1);
    assert!(snapshot(&mut db).is_empty());
}

#[test]
fn format_limits_precede_mutation_and_encoding_failure_leaves_no_edit() {
    let (mut db, _) = owner(1, 100, usize::MAX);
    let bulk = vec![0; MAX_BULK];
    assert!(matches!(
        db.prepare_set(&bulk, &bulk),
        Err(PrepareError::Format(CodecError::Length))
    ));
    assert!(db.prepare_del(&[], None).is_err());
    assert!(matches!(
        db.prepare_del(&[&bulk, &bulk], None),
        Err(PrepareError::Format(CodecError::Length))
    ));
    assert!(db.prepare_del(&[b"k".as_slice(); 64], None).is_err());
    let plan = db.prepare_set(b"k", &bulk).unwrap();
    assert_eq!(
        encode_record(0, plan.time(), 0, plan.effect().unwrap()),
        Err(CodecError::Sequence)
    );
    drop(plan);
    assert!(snapshot(&mut db).is_empty());
    let keys: Vec<_> = (0..63u8).map(|i| [i]).collect();
    for key in &keys {
        db.prepare_set(key, b"").unwrap().apply();
        db.prepare_expire(key, 1).unwrap().apply();
    }
    let keys: Vec<_> = keys.iter().rev().map(|k| k.as_slice()).collect();
    assert_eq!(db.prepare_del(&keys, None).unwrap().apply(), 63);
    assert!(snapshot(&mut db).is_empty());
}

#[test]
fn preparation_reserves_actual_bucket_copies_payload_and_promotes_link_key() {
    let (mut db, clock) = owner(1, 2, 16);
    let key = Bytes::from_static(b"---key---").slice(3..6);
    let value = Bytes::from_static(b"---value---").slice(3..8);
    let plan = db.prepare_set(&key, &value).unwrap();
    let capacity = {
        let entries = &plan.store.shards[0].state.try_lock().unwrap().entries;
        let capacity = entries.capacity();
        assert!(entries.is_empty() && capacity > 0);
        assert!(plan.store.accounting.try_lock().is_ok());
        capacity
    };
    plan.apply();
    let stored_ptr = {
        let state = db.store.shards[0].state.get_mut();
        assert_eq!(state.entries.capacity(), capacity);
        let (stored, entry) = state.entries.get_key_value(&key).unwrap();
        assert_ne!(stored.as_ptr(), key.as_ptr());
        assert_ne!(entry.value.as_ptr(), value.as_ptr());
        stored.as_ptr()
    };
    assert_eq!(ready(db.store.dbsize()), 1);
    let plan = db.prepare_expire(&key, 1).unwrap();
    if let Edit::Link(_, shared, _) = &plan.edit {
        assert_eq!(shared.as_ptr(), stored_ptr);
        assert!(!shared.is_unique());
    } else {
        panic!("first assignment must prepare a shared handle");
    }
    plan.apply();
    clock.set(1000);
    let args = [key.clone(), Bytes::new(), key.clone()];
    assert_eq!(ready(db.store.exists(&args)), 2);
    assert_eq!(ready(db.store.dbsize()), 1);
    clock.set(1001);
    assert_eq!(ready(db.store.exists(&args)), 0);
    assert_eq!(ready(db.store.dbsize()), 0);
    clock.set(10);
    assert_eq!(ready(db.store.get(&key)), None);
    assert_eq!(db.totals(), (1, 8, 1));
    db.prepare_set(&key, b"x").unwrap().apply();
    assert_eq!(
        db.store.shards[0]
            .state
            .get_mut()
            .entries
            .get_key_value(&key)
            .unwrap()
            .0
            .as_ptr(),
        stored_ptr
    );
    assert_eq!(db.totals(), (1, 4, 0));
}

// The common scenario has only two pressure candidates, both sampled in each round.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn integrated_script(db: &mut Exclusive) {
    if let Some(index) = &mut db.store.shards[0].state.get_mut().index {
        index.sampler.script = Some([0, u64::MAX, 3, 3, 1]);
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn integrated_sampler(db: &mut Exclusive) -> Option<(u64, usize)> {
    db.store.shards[0]
        .state
        .get_mut()
        .index
        .as_ref()
        .map(|index| (index.sampler.nonce, index.sampler.draws.get()))
}
