use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};

use super::sharding::key_on;
use super::*;
use Ttl::*;

mod commands;
mod maintenance;

#[derive(Default)]
pub(super) struct ManualClock {
    time: AtomicU64,
    failed: AtomicBool,
    reads: AtomicUsize,
}

impl ManualClock {
    pub(super) fn set(&self, ms: u64) {
        self.time.store(ms, SeqCst);
    }

    pub(super) fn advance(&self, ms: u64) {
        self.set(self.time.load(SeqCst).checked_add(ms).unwrap());
    }

    pub(super) fn fail(&self) {
        self.failed.store(true, SeqCst);
    }

    pub(super) fn reads(&self) -> usize {
        self.reads.load(SeqCst)
    }
}

impl Clock for Arc<ManualClock> {
    fn unix_ms(&self) -> Option<u64> {
        self.reads.fetch_add(1, SeqCst);
        (!self.failed.load(SeqCst)).then(|| self.time.load(SeqCst))
    }
}

pub(super) fn timed(
    shards: usize,
    max_entries: usize,
    max_payload_bytes: usize,
) -> (Store, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::default());
    let db = Store::with_clock(
        StorageLimits {
            max_entries,
            max_payload_bytes,
        },
        ShardCount::new(shards).unwrap(),
        clock.clone(),
    )
    .unwrap();
    (db, clock)
}

// Reconstruct membership from the map, then verify the ring independently.
fn ring(state: &ShardState) -> Vec<Bytes> {
    let mut expected: HashSet<_> = state
        .entries
        .iter()
        .filter_map(|(key, entry)| entry.expiration.as_ref().map(|_| key))
        .collect();
    assert_eq!(state.volatile, expected.len());
    assert_eq!(state.cursor.is_none(), expected.is_empty());
    let mut order = Vec::new();
    if let Some(head) = &state.cursor {
        let mut key = head;
        for _ in 0..state.volatile {
            assert!(expected.remove(key), "duplicate or stale link");
            let (stored, entry) = state.entries.get_key_value(key).unwrap();
            let links = entry.expiration.as_ref().unwrap();
            assert_eq!(key.as_ptr(), stored.as_ptr());
            assert_eq!(
                state.entries[&links.prev].expiration.as_ref().unwrap().next,
                *key
            );
            assert_eq!(
                state.entries[&links.next].expiration.as_ref().unwrap().prev,
                *key
            );
            assert_eq!(
                links.prev.as_ptr(),
                state.entries.get_key_value(&links.prev).unwrap().0.as_ptr()
            );
            order.push(key.clone());
            key = &links.next;
        }
        assert_eq!(key, head);
    }
    assert!(expected.is_empty());
    order
}

// Call only at quiescence with a frozen effective time supplied by the test.
pub(super) async fn reconcile(db: &Store, now: u64, expected: (usize, usize, usize)) {
    let mut live = 0;
    {
        let guards = db.lock_shards(u64::MAX >> (64 - db.shards.len())).await;
        let usage = db.accounting.lock().await;
        let (mut residents, mut payload, mut volatile) = (0, 0, 0);
        let mut charge = 0u128;
        for (index, guard) in guards.iter().flatten().enumerate() {
            ring(guard);
            let local = Accounting {
                entries: guard.entries.len(),
                payload_bytes: guard
                    .entries
                    .iter()
                    .map(|(key, entry)| key.len() + entry.value.len())
                    .sum(),
                volatile: guard
                    .entries
                    .values()
                    .filter(|entry| entry.expiration.is_some())
                    .count(),
            };
            assert_eq!(guard.usage(), local);
            assert_eq!(
                local.charge(),
                local.payload_bytes as u128 + 256 * local.entries as u128
            );
            charge += guard.usage().charge();
            assert!(guard.valid_index());
            for (key, entry) in &guard.entries {
                assert_eq!(index, db.shard_index(key));
                residents += 1;
                payload += key.len() + entry.value.len();
                if let Some(e) = &entry.expiration {
                    volatile += 1;
                    if now > u64::try_from(e.deadline).unwrap() {
                        continue;
                    }
                }
                live += 1;
            }
        }
        assert_eq!((residents, payload, volatile), expected);
        assert_eq!(
            (usage.entries, usage.payload_bytes, usage.volatile),
            expected
        );
        assert_eq!(charge, usage.charge());
        assert_eq!(charge, payload as u128 + 256 * residents as u128);
        assert!(residents <= db.limits.max_entries && payload <= db.limits.max_payload_bytes);
    }
    assert_eq!(db.dbsize().await, live);
}

#[tokio::test]
async fn exact_deadline_and_retained_snapshot_at_every_shard_count() {
    within(async {
        for count in 1..=MAX_SHARD_COUNT {
            let (db, clock) = timed(count, 1, 4);
            let key = key_on(&db, count - 1, 0xff);
            clock.set(1000);
            assert_eq!(db.ttl(&key).await, Missing);
            assert_eq!(db.expire(&key, 1).await, Ok(false));
            db.set(&key, b"v").await.unwrap();
            assert_eq!(db.ttl(&key).await, Permanent);
            assert_eq!(db.expire(&key, 2).await, Ok(true));
            let old = db.get(&key).await.unwrap();
            for (time, remaining) in [
                (1500, 1500),
                (1501, 1499),
                (2500, 500),
                (2501, 499),
                (2999, 1),
                (3000, 0),
            ] {
                clock.set(time);
                assert_eq!(db.ttl(&key).await, RemainingMillis(remaining));
                assert_eq!(db.get(&key).await.as_ref(), Some(&old));
                assert_eq!(db.exists(std::slice::from_ref(&key)).await, 1);
                assert_eq!(db.dbsize().await, 1);
            }
            clock.advance(1);
            assert_eq!(db.ttl(&key).await, Missing);
            assert_eq!(db.get(&key).await, None);
            assert_eq!(db.exists(std::slice::from_ref(&key)).await, 0);
            reconcile(&db, 3001, (1, 4, 1)).await;
            assert_eq!(db.expire(&key, 1).await, Ok(false));
            reconcile(&db, 3001, (0, 0, 0)).await;
            assert_eq!(old, "v");
        }
    })
    .await;
}

#[tokio::test]
async fn renewal_replaces_deadline_even_at_equality() {
    within(async {
        for time in [999, 1000] {
            let (db, clock) = timed(1, 1, 2);
            db.set(b"k", b"v").await.unwrap();
            assert_eq!(db.expire(b"k", 10).await, Ok(true));
            assert_eq!(db.expire(b"k", 1).await, Ok(true));
            assert_eq!(db.ttl(b"k").await, RemainingMillis(1000));
            clock.set(time);
            assert_eq!(db.expire(b"k", 2).await, Ok(true));
            clock.set(1001);
            assert_eq!(db.ttl(b"k").await, RemainingMillis(time + 999));
            clock.set(time + 2001);
            assert_eq!(db.ttl(b"k").await, Missing);
            reconcile(&db, time + 2001, (1, 2, 1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn nonpositive_seconds_remove_once_in_every_state() {
    within(async {
        for seconds in [0, -1, i64::MIN] {
            for time in [None, Some(1000), Some(1001)] {
                let (db, clock) = timed(1, 1, 1);
                db.set(b"", b"").await.unwrap();
                if let Some(ms) = time {
                    assert_eq!(db.expire(b"", 1).await, Ok(true));
                    clock.set(ms);
                }
                assert_eq!(db.expire(b"", seconds).await, Ok(time != Some(1001)));
                assert_eq!(db.expire(b"", seconds).await, Ok(false));
                assert_eq!(db.ttl(b"").await, Missing);
                reconcile(&db, time.unwrap_or_default(), (0, 0, 0)).await;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn clock_failure_freezes_existing_deadlines_and_rejects_assignment() {
    within(async {
        let (db, clock) = timed(3, 2, 4);
        clock.failed.store(true, SeqCst);
        db.set(b"k", b"v").await.unwrap();
        assert_eq!(db.expire(b"k", 1).await, Err(ExpireError::ClockUnavailable));
        assert!(db.clock.failed.load(SeqCst));
        assert_eq!(db.ttl(b"k").await, Permanent);
        clock.failed.store(false, SeqCst);
        for k in [b"k", b"x"] {
            db.set(k, b"v").await.unwrap();
            assert_eq!(db.expire(k, 1).await, Ok(true));
        }
        clock.set(650);
        assert_eq!(db.ttl(b"k").await, RemainingMillis(350));
        clock.failed.store(true, SeqCst);
        clock.set(5000);
        for k in [b"k", b"?"] {
            assert_eq!(db.expire(k, 2).await, Err(ExpireError::ClockUnavailable));
        }
        assert_eq!(db.ttl(b"k").await, RemainingMillis(350));
        assert_eq!(db.expire(b"x", 0).await, Ok(true));
        reconcile(&db, 650, (1, 2, 1)).await;
        clock.failed.store(false, SeqCst);
        assert_eq!(db.ttl(b"k").await, Missing);
        assert_eq!(db.expire(b"k", 1).await, Ok(false));
        reconcile(&db, 5000, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn floor_is_shared_across_shards_and_isolated_between_stores() {
    within(async {
        let (db, clock) = timed(64, 2, 8);
        let other = Store::with_clock(db.limits, ShardCount::default(), clock.clone()).unwrap();
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 63, 2);
        for key in [&a, &b] {
            db.set(key, b"v").await.unwrap();
            assert_eq!(db.expire(key, 1).await, Ok(true));
        }
        other.set(&b, b"v").await.unwrap();
        assert_eq!(other.expire(&b, 1).await, Ok(true));
        clock.set(5000);
        assert_eq!(db.get(&a).await, None);
        clock.set(10);
        assert_eq!(db.get(&b).await, None);
        assert_eq!(other.ttl(&b).await, RemainingMillis(990));
        db.set(&a, b"x").await.unwrap();
        assert_eq!(db.expire(&a, 2).await, Ok(true));
        clock.set(5001);
        assert_eq!(db.ttl(&a).await, RemainingMillis(1999));
        reconcile(&db, 5001, (2, 8, 2)).await;
    })
    .await;
}

#[tokio::test]
async fn overflow_precedes_lookup_and_preserves_the_original_deadline() {
    within(async {
        let (db, clock) = timed(1, 1, 2);
        let max = i64::MAX / 1000;
        db.set(b"k", b"v").await.unwrap();
        for key in [b"k", b"?"] {
            for seconds in [max + 1, i64::MAX] {
                assert_eq!(db.expire(key, seconds).await, Err(ExpireError::OutOfRange));
            }
        }
        assert_eq!(clock.reads(), 0);
        clock.set(807);
        assert_eq!(db.expire(b"k", max).await, Ok(true));
        clock.advance(1);
        for key in [b"k", b"?"] {
            assert_eq!(db.expire(key, max).await, Err(ExpireError::OutOfRange));
        }
        assert_eq!(db.ttl(b"k").await, RemainingMillis(i64::MAX as u64 - 808));
        clock.set(i64::MAX as u64);
        assert_eq!(db.ttl(b"k").await, RemainingMillis(0));
        clock.advance(1);
        assert_eq!(db.ttl(b"k").await, Missing);
        assert_eq!(db.expire(b"k", 1).await, Err(ExpireError::OutOfRange));
        reconcile(&db, i64::MAX as u64 + 1, (1, 2, 1)).await;
        clock.set(u64::MAX);
        assert_eq!(db.expire(b"k", i64::MIN).await, Ok(false));
        reconcile(&db, u64::MAX, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn list_order_survives_renewal_unlink_and_reinsertion() {
    within(async {
        let (db, clock) = timed(1, 4, 8);
        let check = |keys: &[u8]| {
            let state = db.shards[0].state.try_lock().unwrap();
            let order: Vec<_> = ring(&state).iter().map(|k| k[0]).collect();
            assert_eq!(order, keys);
            assert_eq!(db.accounting.try_lock().unwrap().volatile, keys.len());
        };
        check(b"");
        for (i, byte) in b"abcd".iter().enumerate() {
            let key = [*byte];
            db.set(&key, b"x").await.unwrap();
            assert_eq!(db.expire(&key, 1).await, Ok(true));
            check(&b"abcd"[..=i]);
        }
        for seconds in 1..=100 {
            assert_eq!(db.expire(b"b", seconds).await, Ok(true));
            check(b"abcd");
        }
        db.set(b"b", b"x").await.unwrap();
        assert_eq!(db.ttl(b"b").await, Permanent);
        check(b"acd");
        assert_eq!(db.del(&["a".into()]).await, 1);
        check(b"cd");
        assert_eq!(db.expire(b"b", 1).await, Ok(true));
        check(b"cdb");
        assert_eq!(db.expire(b"d", 0).await, Ok(true));
        check(b"cb");
        clock.advance(1001);
        assert_eq!(db.expire(b"c", 1).await, Ok(false));
        check(b"b");
        db.set(b"b", b"y").await.unwrap();
        check(b"");
        reconcile(&db, 1001, (1, 2, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn lazy_sampling_and_binary_duplicate_batches() {
    within(async {
        let (db, clock) = timed(3, 3, 20);
        let a = Bytes::new();
        let b = Bytes::from_static(b"K\xff\0\r\n");
        let c = Bytes::from_static(b"k\xff\0\r\n");
        for key in [&a, &b, &c] {
            db.set(key, b"").await.unwrap();
        }
        let keys = [a.clone(), b.clone(), a.clone(), b.clone()];
        assert_eq!(db.get(&a).await, Some(Bytes::new()));
        assert_eq!(db.ttl(&b).await, Permanent);
        assert_eq!(db.exists(&keys).await, 4);
        assert_eq!(db.dbsize().await, 3);
        assert_eq!(db.del(std::slice::from_ref(&c)).await, 1);
        assert_eq!(db.expire(b"missing", 0).await, Ok(false));
        assert_eq!(clock.reads(), 0);
        assert_eq!(db.expire(&a, 2).await, Ok(true));
        assert_eq!(db.expire(&b, 1).await, Ok(true));
        clock.set(1001);
        assert_eq!(db.exists(&keys).await, 2);
        assert_eq!(clock.reads(), 3);
        assert_eq!(db.dbsize().await, 1);
        assert_eq!(clock.reads(), 4);
        assert_eq!(db.del(&[b.clone(), a.clone(), a, b]).await, 1);
        assert_eq!(db.del(&keys).await, 0);
        assert_eq!(clock.reads(), 5);
        reconcile(&db, 1001, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn expired_residents_hold_capacity_until_replaced_or_reclaimed() {
    within(async {
        for (entries, bytes, error) in [
            (1, 8, StorageError::EntryLimitExceeded),
            (2, 4, StorageError::PayloadLimitExceeded),
            (1, 4, StorageError::EntryLimitExceeded),
        ] {
            let (db, clock) = timed(3, entries, bytes);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 2, 2);
            let c = key_on(&db, 0, 3);
            db.set(&a, b"v").await.unwrap();
            assert_eq!(db.expire(&a, 1).await, Ok(true));
            clock.advance(1001);
            for key in [&b, &c] {
                assert_eq!(db.set(key, b"v").await, Err(error));
            }
            reconcile(&db, 1001, (1, 4, 1)).await;
            db.set(&a, b"").await.unwrap();
            reconcile(&db, 1001, (1, 3, 0)).await;
            db.set(&a, b"w").await.unwrap();
            assert_eq!(db.ttl(&a).await, Permanent);
            assert_eq!(db.expire(&a, 1).await, Ok(true));
            clock.advance(1001);
            assert_eq!(db.del(&[a.clone(), a]).await, 0);
            db.set(&b, b"z").await.unwrap();
            reconcile(&db, 2002, (1, 4, 0)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn rejection_and_simulated_preparation_failure_leave_links_intact() {
    within(async {
        let (db, clock) = timed(1, 1, 3);
        db.set(b"k", b"v").await.unwrap();
        assert_eq!(db.expire(b"k", 1).await, Ok(true));
        for time in [500, 1001] {
            clock.set(time);
            let limit = StorageError::PayloadLimitExceeded;
            let failed = StorageError::ReservationFailed;
            assert_eq!(db.set(b"k", b"xxx").await, Err(limit));
            {
                let mut shard = db.shards[0].state.lock().await;
                let mut usage = db.accounting.lock().await;
                for (len, expected) in [(2, failed), (3, limit)] {
                    assert_eq!(
                        db.commit_set(&mut shard, &mut usage, b"k", Some(1), len, Err(failed)),
                        Err(expected)
                    );
                }
                let entry = &shard.entries[b"k".as_slice()];
                assert_eq!(entry.value, "v");
                assert_eq!(entry.expiration.as_ref().unwrap().deadline, 1000);
            }
            reconcile(&db, time, (1, 2, 1)).await;
        }
    })
    .await;
}
