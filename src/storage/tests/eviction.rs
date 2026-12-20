use super::{
    adversarial::{commit_between_checks, final_wait},
    expiration::{ManualClock, reconcile},
    sharding::key_on,
    *,
};
use std::collections::BTreeMap;

fn sampled(
    shards: usize,
    entries: usize,
    payload: usize,
    ceiling: usize,
) -> (Store, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::default());
    let db = Store::with_clock_and_policy(
        StorageLimits {
            max_entries: entries,
            max_payload_bytes: payload,
        },
        ShardCount::new(shards).unwrap(),
        clock.clone(),
        MemoryPolicy::sampled_lru(ceiling).unwrap(),
        true,
    )
    .unwrap();
    (db, clock)
}

type Residents = BTreeMap<Bytes, (Bytes, Option<i64>, Stamp)>;

async fn snapshot(db: &Store) -> Residents {
    let guards = db.lock_shards(u64::MAX >> (64 - db.shards.len())).await;
    guards
        .iter()
        .flatten()
        .flat_map(|shard| {
            shard.entries.iter().map(|(key, entry)| {
                (
                    key.clone(),
                    (
                        entry.value.clone(),
                        entry.expiration.as_ref().map(|e| e.deadline),
                        entry.stamp,
                    ),
                )
            })
        })
        .collect()
}

#[tokio::test]
async fn m6d_relief_at_each_ceiling_and_snapshot_survival() {
    within(async {
        for (entries, payload, ceiling) in [(2, 100, 1000), (10, 6, 1000), (10, 100, 518)] {
            let (db, clock) = sampled(1, entries, payload, ceiling);
            db.set(b"a", b"12").await.unwrap();
            db.set(b"b", b"34").await.unwrap();
            assert_eq!(clock.reads(), 0);
            let held = db.get(b"a").await.unwrap();
            // b is older after the GET. Touch b to make a the victim.
            db.get(b"b").await.unwrap();
            db.set(b"c", b"56").await.unwrap();
            assert_eq!(held, "12");
            let actual = snapshot(&db).await;
            assert_eq!(
                actual.keys().map(Bytes::as_ref).collect::<Vec<_>>(),
                [b"b", b"c"]
            );
            assert_eq!(actual[b"c".as_slice()].0, "56");
            reconcile(&db, 0, (2, 6, 0)).await;
            assert_eq!(clock.reads(), 0);
        }
    })
    .await;
}

#[tokio::test]
async fn m6d_local_pressure_and_empty_shard_starvation_all_topologies() {
    within(async {
        for count in 1..=64 {
            let (db, _) = sampled(count, 10, 100, 520);
            let a = key_on(&db, count - 1, 0);
            let b = key_on(&db, count - 1, 1);
            let c = key_on(&db, count - 1, 2);
            db.set(&a, b"v").await.unwrap();
            db.set(&b, b"v").await.unwrap();
            if count > 1 {
                let empty = key_on(&db, 0, 3);
                let before = snapshot(&db).await;
                assert_eq!(
                    db.set(&empty, b"v").await,
                    Err(StorageError::MemoryLimitExceeded)
                );
                assert_eq!(snapshot(&db).await, before);
            }
            db.set(&c, b"v").await.unwrap();
            assert_eq!(db.get(&a).await, None);
            reconcile(&db, 0, (2, 8, 0)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn m6d_expiration_priority_equality_and_expired_target_exclusion() {
    within(async {
        for time in [999, 1000, 1001] {
            let (db, clock) = sampled(1, 2, 10, 1000);
            db.set(b"a", b"v").await.unwrap();
            db.set(b"b", b"v").await.unwrap();
            db.expire(b"b", 1).await.unwrap(); // b is newest.
            let reads = clock.reads();
            clock.set(time);
            db.set(b"c", b"v").await.unwrap();
            assert_eq!(clock.reads(), reads + 2);
            let actual = snapshot(&db).await;
            assert_eq!(actual.contains_key(b"a".as_slice()), time > 1000);
            assert_eq!(actual.contains_key(b"b".as_slice()), time <= 1000);
            reconcile(&db, time, (2, 4, usize::from(time <= 1000))).await;
        }
        let (db, clock) = sampled(1, 2, 6, 1000);
        db.set(b"a", b"1").await.unwrap();
        db.set(b"b", b"123").await.unwrap();
        db.expire(b"a", 1).await.unwrap();
        clock.set(1001);
        let reads = clock.reads();
        db.set(b"a", b"12345").await.unwrap();
        assert_eq!(clock.reads(), reads); // only sampled b, no deadline
        assert_eq!(db.ttl(b"a").await, Ttl::Permanent);
        reconcile(&db, 1001, (1, 6, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_scripted_rounds_match_independent_dense_model_and_bounds() {
    within(async {
        let script = [0, u64::MAX, 3, 3, 1];
        for target_bytes in [16, 17] {
            let (db, clock) = sampled(1, 100, 64, 30_000);
            // 32 pairs, two payload bytes each. Each victim supplies 2 bytes.
            for key in 0..32u8 {
                db.set(&[key], &[key]).await.unwrap();
            }
            // Set several expiry stamps newer than all permanent entries.
            for key in [2, 7, 12, 29] {
                db.expire(&[key], 1).await.unwrap();
            }
            clock.set(1001);
            let before = snapshot(&db).await;
            let start = u64::MAX - 2;
            let mut nonce = start;
            let mut available = {
                let mut shard = db.shards[0].state.lock().await;
                let index = shard.index.as_mut().unwrap();
                index.sampler.nonce = start;
                index.sampler.script = Some(script);
                index.keys.clone()
            };
            let mut expected = before.clone();
            let mut probes = 0;
            for _ in 0..16 {
                let mut pool: Vec<_> = (0..available.len()).collect();
                let mut sample = Vec::new();
                for _ in 0..pool.len().min(5) {
                    let draw = script[(nonce % 5) as usize];
                    nonce = nonce.wrapping_add(1);
                    probes += 1;
                    let position = (draw % pool.len() as u64) as usize;
                    sample.push(pool.swap_remove(position));
                }
                let winner = *sample
                    .iter()
                    .min_by_key(|&&position| {
                        let key = &available[position];
                        let (_, deadline, stamp) = &expected[key];
                        (deadline.is_none_or(|d| d >= 1001), *stamp, key.clone())
                    })
                    .unwrap();
                expected.remove(&available.swap_remove(winner));
            }
            assert_eq!(probes, 80);
            let value = vec![0; target_bytes * 2 - 1];
            let reads = clock.reads();
            let result = db.set(b"z", &value).await;
            if target_bytes == 16 {
                result.unwrap();
                let mut expected_keys: Vec<_> = expected.keys().cloned().collect();
                expected_keys.push(Bytes::from_static(b"z"));
                expected_keys.sort();
                let actual = snapshot(&db).await;
                assert_eq!(actual.keys().cloned().collect::<Vec<_>>(), expected_keys);
                for (key, entry) in &expected {
                    assert_eq!(&actual[key], entry);
                }
                assert_eq!(clock.reads(), reads + 2);
                reconcile(
                    &db,
                    1001,
                    (
                        17,
                        64,
                        expected.values().filter(|(_, d, _)| d.is_some()).count(),
                    ),
                )
                .await;
                let shard = db.shards[0].state.lock().await;
                let index = shard.index.as_ref().unwrap();
                available.push(Bytes::from_static(b"z"));
                assert_eq!(index.keys, available);
                let sampler = &index.sampler;
                assert_eq!(sampler.draws.get(), 160);
                assert_eq!(sampler.nonce, nonce);
            } else {
                assert_eq!(result, Err(StorageError::PayloadLimitExceeded));
                assert_eq!(snapshot(&db).await, before);
                let shard = db.shards[0].state.lock().await;
                let sampler = &shard.index.as_ref().unwrap().sampler;
                assert_eq!(sampler.draws.get(), 80);
                assert_eq!(sampler.nonce, start);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn m6d_pair_and_record_bounds_reject_without_removals() {
    within(async {
        let (db, _) = sampled(1, 2, 3 * 1024 * 1024, 4 * 1024 * 1024);
        let key = vec![0; 1024 * 1024];
        let value = vec![1; 1024 * 1024];
        db.set(&key, b"").await.unwrap();
        db.set(b"a", b"v").await.unwrap();
        let before = snapshot(&db).await;
        // One oldest 1 MiB victim plus a 1 MiB new value exceeds the wire cap.
        assert_eq!(
            db.set(b"b", &value).await,
            Err(StorageError::EvictionRecordLimitExceeded)
        );
        assert_eq!(
            db.set(&key, &value).await,
            Err(StorageError::EvictionRecordLimitExceeded)
        );
        assert_eq!(snapshot(&db).await, before);
        let (small, _) = sampled(1, 2, 4, 260);
        small.set(b"a", b"").await.unwrap();
        assert_eq!(
            small.set(b"b", b"1234").await,
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(small.set(b"b", b"123").await, Ok(()));
        assert_eq!(small.set(b"c", b"123").await, Ok(()));
        reconcile(&small, 0, (1, 4, 0)).await;
        let (small, _) = sampled(1, 2, 100, 260);
        assert_eq!(
            small.set(b"b", b"1234").await,
            Err(StorageError::MemoryLimitExceeded)
        );
    })
    .await;
}

#[tokio::test]
async fn m6d_distinct_shard_competition_changes_final_plan_and_cancellation() {
    within(async {
        for (entries, payload, ceiling) in [(3, 100, 1000), (10, 12, 3000), (10, 100, 780)] {
            let (db, _) = sampled(3, entries, payload, ceiling);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 0, 2);
            let target = key_on(&db, 0, 3);
            let other = key_on(&db, 2, 4);
            db.set(&a, b"a").await.unwrap();
            db.set(&b, b"b").await.unwrap();
            // Initial target plan has no victims; competing SET consumes slack.
            assert_eq!(commit_between_checks(&db, &target, b"c", &other), Ok(()));
            assert_eq!(db.get(&a).await, None);
            reconcile(&db, 0, (3, 12, 0)).await;
            let new = key_on(&db, 0, 5);
            let before = snapshot(&db).await;
            let nonce = db.shards[0]
                .state
                .lock()
                .await
                .index
                .as_ref()
                .unwrap()
                .sampler
                .nonce;
            let mut writer = Box::pin(db.set(&new, b"d"));
            let guard = final_wait(&db, 0, writer.as_mut());
            drop(writer);
            drop(guard);
            assert_eq!(snapshot(&db).await, before);
            assert_eq!(
                db.shards[0]
                    .state
                    .lock()
                    .await
                    .index
                    .as_ref()
                    .unwrap()
                    .sampler
                    .nonce,
                nonce
            );
        }
    })
    .await;
}

#[tokio::test]
async fn m6d_clock_rollback_and_unavailability_use_protected_floor() {
    within(async {
        let (db, clock) = sampled(1, 2, 100, 1000);
        db.set(b"a", b"v").await.unwrap();
        db.set(b"b", b"v").await.unwrap();
        db.expire(b"b", 1).await.unwrap();
        clock.set(1001);
        assert_eq!(db.get(b"b").await, None);
        clock.set(0);
        clock.fail();
        db.set(b"c", b"v").await.unwrap();
        assert_eq!(db.get(b"b").await, None);
        reconcile(&db, 1001, (2, 4, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_final_plan_expands_and_failure_precedence_after_competing_commit() {
    within(async {
        use super::adversarial::commit_between_checks_with;
        use crate::storage::exclusive::tests::fail_reservation;
        for failure in [None, Some("value")] {
            let (db, _) = sampled(3, 10, 12, 3000);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 0, 2);
            let target = key_on(&db, 0, 3);
            let other = key_on(&db, 2, 4);
            db.set(&a, b"a").await.unwrap();
            db.set(&b, b"b").await.unwrap();
            let before = snapshot(&db).await;
            let result = commit_between_checks_with(&db, &target, b"12345", &other, || {
                if let Some(stage) = failure {
                    fail_reservation(stage);
                }
            });
            if failure.is_some() {
                assert_eq!(result, Err(StorageError::ReservationFailed));
                let actual = snapshot(&db).await;
                assert_eq!(actual.len(), 3);
                for (key, value) in &before {
                    assert_eq!(&actual[key], value);
                }
                reconcile(&db, 0, (3, 12, 0)).await;
            } else {
                assert_eq!(result, Ok(()));
                let actual = snapshot(&db).await;
                assert_eq!(actual.len(), 2);
                assert_eq!(actual[&target].0, "12345");
                assert!(!actual.contains_key(&a));
                assert!(!actual.contains_key(&b));
                reconcile(&db, 0, (2, 12, 0)).await;
            }
            let shard = db.shards[0].state.lock().await;
            let sampler = &shard.index.as_ref().unwrap().sampler;
            assert_eq!(sampler.draws.get(), 5); // 2 initial + 2 and 1 final
            assert_eq!(sampler.nonce, if failure.is_some() { 0 } else { 3 });
        }
        // The other shard wins the remaining bytes; final admission cannot
        // relieve enough even with all eligible victims. Limit wins over failure.
        let (db, _) = sampled(3, 10, 8, 3000);
        let a = key_on(&db, 0, 1);
        let target = key_on(&db, 0, 2);
        let other = key_on(&db, 2, 3);
        db.set(&a, b"a").await.unwrap();
        db.expire(&a, 1).await.unwrap();
        let before = snapshot(&db).await;
        assert_eq!(
            commit_between_checks_with(&db, &target, b"12345", &other, || fail_reservation(
                "value"
            )),
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(snapshot(&db).await[&a], before[&a]);
        reconcile(&db, 0, (2, 8, 1)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_shared_preparation_failures_and_binary_ties() {
    within(async {
        use crate::storage::exclusive::tests::fail_reservation;
        let (db, clock) = sampled(1, 2, 12, 1000);
        db.set(b"\xff", b"v").await.unwrap();
        db.set(b"", b"v").await.unwrap();
        db.expire(b"", 1).await.unwrap();
        let before = snapshot(&db).await;
        for stage in ["bucket", "index", "key", "index_handle", "value"] {
            let reads = clock.reads();
            fail_reservation(stage);
            assert_eq!(
                db.set(b"x", b"v").await,
                Err(StorageError::ReservationFailed)
            );
            assert_eq!(clock.reads(), reads + 2);
            assert_eq!(snapshot(&db).await, before);
            let shard = db.shards[0].state.lock().await;
            assert_eq!(shard.index.as_ref().unwrap().sampler.nonce, 0);
            assert!(shard.valid_index());
        }
        // At full recency saturation equal stamps use binary key order.
        {
            let mut shard = db.shards[0].state.lock().await;
            let max = Stamp {
                era: u64::MAX,
                tick: u64::MAX,
            };
            shard.index.as_mut().unwrap().clock = max;
            for entry in shard.entries.values_mut() {
                entry.stamp = max;
            }
        }
        db.set(b"x", b"v").await.unwrap();
        let actual = snapshot(&db).await;
        assert!(!actual.contains_key(b"".as_slice()));
        assert!(actual.contains_key(b"\xff".as_slice()));
        reconcile(&db, 0, (2, 4, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_readers_see_only_complete_composite_and_expiry_index_repairs() {
    within(async {
        let (db, _) = sampled(1, 3, 6, 1000);
        for key in [b"a", b"b", b"c"] {
            db.set(key, b"v").await.unwrap();
            db.expire(key, 1).await.unwrap();
        }
        let held = db.get(b"a").await.unwrap();
        let keys: Vec<_> = [b"a", b"b", b"c", b"a", b"b", b"c", b"z"]
            .into_iter()
            .map(|k| Bytes::copy_from_slice(k))
            .collect();
        assert_eq!(db.exists(&keys).await, 6);
        let mut writer = Box::pin(db.set(b"z", b"12345"));
        let guard = final_wait(&db, 0, writer.as_mut());
        let mut reader = Box::pin(db.exists(&keys));
        let mut get = Box::pin(db.get(b"a"));
        let mut size = Box::pin(db.dbsize());
        let reversed: Vec<_> = keys.iter().rev().cloned().collect();
        let mut deletion = Box::pin(db.del(&reversed));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(reader.as_mut().poll(&mut cx).is_pending());
        assert!(get.as_mut().poll(&mut cx).is_pending());
        assert!(size.as_mut().poll(&mut cx).is_pending());
        assert!(deletion.as_mut().poll(&mut cx).is_pending());
        assert_eq!(db.expiration_maintenance().cycle().inspected, 0);
        drop(guard);
        assert_eq!(
            writer.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        );
        assert_eq!(reader.as_mut().poll(&mut cx), std::task::Poll::Ready(1));
        assert_eq!(get.as_mut().poll(&mut cx), std::task::Poll::Ready(None));
        assert_eq!(size.as_mut().poll(&mut cx), std::task::Poll::Ready(1));
        assert_eq!(held, "v");
        assert_eq!(deletion.as_mut().poll(&mut cx), std::task::Poll::Ready(1));
        reconcile(&db, 0, (0, 0, 0)).await;
        db.set(b"z", b"v").await.unwrap();
        assert_eq!(db.expire(b"z", 1).await, Ok(true));
        reconcile(&db, 0, (1, 2, 1)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_other_shard_expired_backlog_is_not_reclaimed_on_pressure() {
    within(async {
        let (db, clock) = sampled(3, 2, 8, 520);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 0, 2);
        let c = key_on(&db, 2, 3);
        db.set(&a, b"v").await.unwrap();
        db.set(&b, b"v").await.unwrap();
        db.expire(&a, 1).await.unwrap();
        db.expire(&b, 1).await.unwrap();
        clock.set(1001);
        let reads = clock.reads();
        let before = snapshot(&db).await;
        assert_eq!(
            db.set(&c, b"v").await,
            Err(StorageError::EntryLimitExceeded)
        );
        assert_eq!(clock.reads(), reads);
        assert_eq!(snapshot(&db).await, before);
        reconcile(&db, 1001, (2, 8, 2)).await;
        assert_eq!(db.expiration_maintenance().cycle().removed, 2);
        db.set(&c, b"v").await.unwrap();
        reconcile(&db, 1001, (1, 4, 0)).await;
    })
    .await;
}

#[test]
fn m6d_wide_projection_relief_before_narrowing() {
    use crate::storage::eviction::Projection;
    let db = Store::new(StorageLimits {
        max_entries: usize::MAX,
        max_payload_bytes: usize::MAX,
    })
    .unwrap();
    let current = Accounting {
        entries: usize::MAX,
        payload_bytes: usize::MAX,
        volatile: 0,
    };
    let mut projected = Projection::set(current, None, 1, 1);
    assert_eq!(projected.admit(&db), Err(StorageError::EntryLimitExceeded));
    let victim = Entry {
        value: Bytes::from_static(b"v"),
        expiration: None,
        slot: None,
        stamp: Stamp::default(),
    };
    projected.remove(0, &victim);
    assert_eq!(
        projected.admit(&db),
        Err(StorageError::PayloadLimitExceeded)
    );
    projected.remove(0, &victim);
    assert_eq!(
        projected.admit(&db),
        Ok(Accounting {
            entries: usize::MAX - 1,
            payload_bytes: usize::MAX,
            volatile: 0
        })
    );
}

#[tokio::test]
async fn m6d_final_record_sizing_precedes_preparation_error() {
    within(async {
        use super::adversarial::commit_between_checks_with;
        use crate::persistence::MAX_BULK;
        use crate::storage::exclusive::tests::fail_reservation;
        let (db, _) = sampled(2, 10, 2 * MAX_BULK + 3, 4 * MAX_BULK);
        let mut large = vec![0; MAX_BULK];
        for n in 0..=u16::MAX {
            large[..2].copy_from_slice(&n.to_be_bytes());
            if db.shard_index(&large) == 0 {
                break;
            }
        }
        assert_eq!(db.shard_index(&large), 0);
        let target = key_on(&db, 0, 1);
        let other = key_on(&db, 1, 2);
        db.set(&large, b"").await.unwrap();
        let before = snapshot(&db).await;
        assert_eq!(
            commit_between_checks_with(&db, &target, &vec![0; MAX_BULK], &other, || {
                fail_reservation("value")
            }),
            Err(StorageError::EvictionRecordLimitExceeded)
        );
        let actual = snapshot(&db).await;
        assert_eq!(actual[large.as_slice()], before[large.as_slice()]);
        assert!(!actual.contains_key(&target));
        assert_eq!(
            db.shards[0]
                .state
                .lock()
                .await
                .index
                .as_ref()
                .unwrap()
                .sampler
                .nonce,
            0
        );
        reconcile(&db, 0, (2, MAX_BULK + 4, 0)).await;
    })
    .await;
}

#[test]
fn m6d_validated_policy_construction_and_legacy_defaults() {
    for ceiling in [0, 255] {
        assert_eq!(
            MemoryPolicy::sampled_lru(ceiling),
            Err(StorageError::InvalidLimits)
        );
        assert_eq!(
            MemoryPolicy::noeviction(Some(ceiling)),
            Err(StorageError::InvalidLimits)
        );
    }
    let db = Store::with_memory_policy(
        StorageLimits::default(),
        ShardCount::new(3).unwrap(),
        MemoryPolicy::sampled_lru(256).unwrap(),
    )
    .unwrap();
    assert!(
        db.shards
            .iter()
            .all(|shard| shard.state.try_lock().unwrap().index.is_some())
    );
    let db = Store::new(StorageLimits::default()).unwrap();
    assert!(
        db.shards
            .iter()
            .all(|shard| shard.state.try_lock().unwrap().index.is_none())
    );
}

#[tokio::test]
async fn m6d_queued_renewal_and_same_shard_set_follow_composite_publication() {
    within(async {
        let (db, clock) = sampled(1, 3, 12, 2000);
        for key in [b"a", b"b", b"c"] {
            db.set(key, b"v").await.unwrap();
            db.expire(key, 1).await.unwrap();
        }
        // A new pair needs two victims to fit the payload ceiling. c is
        // newest and survives; queued renewal sees it only after publication.
        let mut writer = Box::pin(db.set(b"z", b"123456789"));
        let guard = final_wait(&db, 0, writer.as_mut());
        let mut renewal = Box::pin(db.expire(b"c", 2));
        let mut next_set = Box::pin(db.set(b"z", b"same"));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(renewal.as_mut().poll(&mut cx).is_pending());
        assert!(next_set.as_mut().poll(&mut cx).is_pending());
        clock.set(1000);
        assert_eq!(db.expiration_maintenance().cycle().removed, 0);
        drop(guard);
        assert_eq!(
            writer.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        );
        assert_eq!(
            renewal.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(true))
        );
        assert_eq!(
            next_set.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        );
        let actual = snapshot(&db).await;
        assert_eq!(actual.len(), 2);
        assert_eq!(actual[b"c".as_slice()].1, Some(3000));
        assert_eq!(actual[b"z".as_slice()].0, "same");
        reconcile(&db, 1000, (2, 7, 1)).await;
    })
    .await;
}

#[tokio::test]
async fn m6d_sparse_high_water_index_exhaustion_and_accounting_free_reads() {
    within(async {
        let (db, _) = sampled(1, 128, 512, 40_000);
        for n in 0..128u8 {
            db.set(&[n], b"v").await.unwrap();
        }
        let keys: Vec<_> = (0..126u8).map(|n| Bytes::copy_from_slice(&[n])).collect();
        assert_eq!(db.del(&keys).await, 126);
        let a = [126];
        let b = [127];
        {
            let _guard = db.accounting.lock().await;
            assert_eq!(db.get(&a).await, Some(Bytes::from_static(b"v")));
            assert_eq!(db.ttl(&a).await, Ttl::Permanent);
            assert_eq!(
                db.exists(&[Bytes::copy_from_slice(&a), Bytes::copy_from_slice(&a)])
                    .await,
                2
            );
        }
        // Replace an existing target while requiring removal of the only
        // other resident. The resident array is sparse in capacity, dense in
        // occupied slots. Exactly one draw per check; target is excluded.
        let value = vec![0; 511];
        db.set(&a, &value).await.unwrap();
        let shard = db.shards[0].state.lock().await;
        let index = shard.index.as_ref().unwrap();
        assert!(index.keys.capacity() >= 128);
        assert_eq!(index.keys, [Bytes::copy_from_slice(&a)]);
        assert_eq!(index.sampler.draws.get(), 2);
        assert_eq!(index.sampler.nonce, 1);
        assert!(!shard.entries.contains_key(b.as_slice()));
        drop(shard);
        reconcile(&db, 0, (1, 512, 0)).await;
    })
    .await;
}
