use super::{
    expiration::{ManualClock, reconcile},
    sharding::key_on,
    *,
};

fn bounded(
    shards: usize,
    entries: usize,
    payload: usize,
    budget: usize,
) -> (Store, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::default());
    let db = Store::with_clock_and_memory(
        StorageLimits {
            max_entries: entries,
            max_payload_bytes: payload,
        },
        ShardCount::new(shards).unwrap(),
        clock.clone(),
        Some(budget),
    )
    .unwrap();
    (db, clock)
}

#[test]
fn m6_budget_wide_arithmetic_and_remainder_at_all_topologies() {
    let max = usize::MAX;
    let usage = Accounting {
        entries: max,
        payload_bytes: max,
        volatile: max,
    };
    assert_eq!(usage.charge(), 257 * max as u128);
    for count in 1..=64 {
        for bytes in [256, 257, 1000, max] {
            let budget = MemoryBudget::new(bytes).unwrap();
            let shares: Vec<_> = (0..count).map(|i| budget.nominal(count, i)).collect();
            assert_eq!(shares.iter().sum::<u128>(), bytes as u128);
            assert!(shares.windows(2).all(|s| s[0] >= s[1] && s[0] - s[1] <= 1));
            assert_eq!(
                budget.effective(Accounting::default(), Accounting::default()),
                bytes as u128
            );
        }
    }
    let budget = MemoryBudget::new(1000).unwrap();
    let global = Accounting {
        entries: 3,
        payload_bytes: 192,
        volatile: 0,
    };
    for (local, expected) in [
        (
            Accounting {
                entries: 2,
                payload_bytes: 188,
                volatile: 0,
            },
            740,
        ),
        (
            Accounting {
                entries: 1,
                payload_bytes: 4,
                volatile: 0,
            },
            300,
        ),
        (Accounting::default(), 40),
    ] {
        assert_eq!(budget.effective(global, local), expected);
    }
    for bytes in [0, 1, 255] {
        assert!(matches!(
            Store::with_memory_limit(StorageLimits::default(), ShardCount::default(), Some(bytes)),
            Err(StorageError::InvalidLimits)
        ));
    }
    let (db, _) = bounded(1, max, max, max);
    let entry_full = Accounting {
        entries: max,
        ..Accounting::default()
    };
    assert_eq!(
        db.admit_set(entry_full, entry_full, None, max, max),
        Err(StorageError::EntryLimitExceeded)
    );
    let payload_full = Accounting {
        entries: 1,
        payload_bytes: max,
        volatile: 0,
    };
    assert_eq!(
        db.admit_set(payload_full, payload_full, None, 1, 0),
        Err(StorageError::PayloadLimitExceeded)
    );
    let at_ceiling = Accounting {
        entries: 1,
        payload_bytes: max - 256,
        volatile: 0,
    };
    assert_eq!(
        db.admit_set(at_ceiling, at_ceiling, Some(0), 0, 0),
        Ok(at_ceiling)
    );
    assert_eq!(
        db.admit_set(at_ceiling, at_ceiling, Some(0), 0, 1),
        Err(StorageError::MemoryLimitExceeded)
    );
}

#[tokio::test]
async fn m6_empty_entry_minimum_ceiling_and_final_error_precedence() {
    within(async {
        let db = Store::with_memory_limit(
            StorageLimits::default(),
            ShardCount::new(64).unwrap(),
            Some(256),
        )
        .unwrap();
        db.set(b"", b"").await.unwrap();
        assert_eq!(
            db.set(b"", b"v").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(
            db.set(b"x", b"").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        let mut shard = db.shards[db.shard_index(b"")].state.lock().await;
        let mut usage = db.accounting.lock().await;
        assert_eq!(
            db.commit_set(
                &mut shard,
                &mut usage,
                b"",
                Some(0),
                1,
                Err(StorageError::ReservationFailed)
            ),
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(
            db.commit_set(
                &mut shard,
                &mut usage,
                b"",
                Some(0),
                0,
                Err(StorageError::ReservationFailed)
            ),
            Err(StorageError::ReservationFailed)
        );
        assert_eq!(shard.usage().charge(), 256);
        drop(usage);
        drop(shard);
        assert_eq!(db.del(&[Bytes::new()]).await, 1);
        assert_eq!(
            db.set(b"x", b"").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        let (small, _) = bounded(64, 1, 1, 257);
        small.set(b"x", b"").await.unwrap();
        assert_eq!(
            small.set(b"", b"xx").await,
            Err(StorageError::EntryLimitExceeded)
        );
        assert_eq!(
            small.set(b"x", b"xx").await,
            Err(StorageError::PayloadLimitExceeded)
        );
        reconcile(&small, 0, (1, 1, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn m6_elastic_admission_and_disabled_index_at_every_shard_count() {
    within(async {
        for count in 1..=64 {
            let (db, _) = bounded(count, 3, 100, 520);
            let a = key_on(&db, count - 1, 0);
            let b = key_on(&db, count - 1, 1);
            let c = key_on(&db, 0, 2);
            db.set(&a, b"a").await.unwrap();
            db.set(&b, b"b").await.unwrap();
            assert_eq!(
                db.set(&c, b"").await,
                Err(StorageError::MemoryLimitExceeded)
            );
            reconcile(&db, 0, (2, 8, 0)).await;
            assert_eq!(db.del(&[a.clone(), a]).await, 1);
            db.set(&c, b"").await.unwrap();
            reconcile(&db, 0, (2, 7, 0)).await;
            for shard in &db.shards {
                let shard = shard.state.lock().await;
                assert!(shard.index.is_none());
                assert!(
                    shard
                        .entries
                        .values()
                        .all(|entry| entry.stamp == Stamp::default())
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn m6_accounting_charge_tracks_physical_residents_and_snapshot_lifetime() {
    within(async {
        let (db, clock) = bounded(1, 10, 100, 520);
        db.shards[0].state.lock().await.rebuild_index().unwrap();
        db.set(b"", b"").await.unwrap();
        db.set(b"\xff", b"1234567").await.unwrap();
        reconcile(&db, 0, (2, 8, 0)).await;
        let old = db.get(b"\xff").await.unwrap();
        db.expire(b"\xff", 1).await.unwrap();
        db.expire(b"\xff", 2).await.unwrap();
        assert_eq!(
            db.set(b"\xff", b"12345678").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(db.ttl(b"\xff").await, Ttl::RemainingMillis(2000));
        db.set(b"\xff", b"1234567").await.unwrap();
        db.set(b"\xff", b"2").await.unwrap();
        reconcile(&db, 0, (2, 2, 0)).await;
        assert_eq!(old, "1234567");
        db.expire(b"\xff", 1).await.unwrap();
        clock.set(1001);
        assert_eq!(db.get(b"\xff").await, None);
        reconcile(&db, 1001, (2, 2, 1)).await;
        assert_eq!(db.expiration_maintenance().cycle().removed, 1);
        reconcile(&db, 1001, (1, 0, 0)).await;
        assert_eq!(db.expire(b"", 0).await, Ok(true));
        reconcile(&db, 1001, (0, 0, 0)).await;
        let shard = db.shards[0].state.lock().await;
        assert!(shard.index.as_ref().unwrap().keys.capacity() >= 2);
        assert_eq!(shard.usage().charge(), 0);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m6_concurrent_memory_admission_preserves_rejected_overwrite() {
    within(async {
        let (db, _) = bounded(3, 3, 100, 520);
        let db = Arc::new(db);
        let a = key_on(&db, 0, 0);
        let b = key_on(&db, 2, 1);
        db.set(&a, b"a").await.unwrap();
        db.expire(&a, 1).await.unwrap();
        let results = race(&db, 2, |db, id| {
            let key = if id == 0 { a.clone() } else { b.clone() };
            async move {
                if id == 0 {
                    db.set(&key, b"aa").await
                } else {
                    db.set(&key, b"b").await
                }
            }
        })
        .await;
        if results[0].is_ok() {
            assert_eq!(results[1], Err(StorageError::MemoryLimitExceeded));
            reconcile(&db, 0, (1, 5, 0)).await;
        } else {
            assert_eq!(results, [Err(StorageError::MemoryLimitExceeded), Ok(())]);
            assert_eq!(db.get(&a).await, Some("a".into()));
            assert_eq!(db.ttl(&a).await, Ttl::RemainingMillis(1000));
            reconcile(&db, 0, (2, 8, 1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn m6_recency_carry_saturation_and_shard_only_touches() {
    within(async {
        let (db, clock) = bounded(2, 3, 100, 520);
        let a = key_on(&db, 0, 0);
        let b = key_on(&db, 1, 1);
        for shard in &db.shards {
            shard.state.lock().await.rebuild_index().unwrap();
        }
        db.set(&a, b"").await.unwrap();
        db.set(&b, b"").await.unwrap();
        let stamp = |era, tick| Stamp { era, tick };
        db.shards[0]
            .state
            .lock()
            .await
            .index
            .as_mut()
            .unwrap()
            .clock = stamp(7, u64::MAX - 1);
        {
            let _accounting = db.accounting.lock().await;
            assert_eq!(db.get(&a).await, Some(Bytes::new()));
            assert_eq!(db.ttl(&a).await, Ttl::Permanent);
        }
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(8, 0)
        );
        assert_eq!(
            db.shards[1].state.lock().await.entries[&b].stamp,
            stamp(0, 1)
        );
        assert_eq!(db.exists(&[a.clone(), a.clone()]).await, 2);
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(8, 2)
        );
        db.expire(&a, 1).await.unwrap();
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(8, 3)
        );
        assert_eq!(db.dbsize().await, 2);
        assert_eq!(
            db.set(&a, b"123").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(8, 3)
        );
        db.shards[0]
            .state
            .lock()
            .await
            .index
            .as_mut()
            .unwrap()
            .clock = stamp(u64::MAX, u64::MAX - 1);
        db.get(&a).await;
        db.get(&a).await;
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(u64::MAX, u64::MAX)
        );
        clock.set(1001);
        assert_eq!(db.get(&a).await, None);
        assert_eq!(db.exists(std::slice::from_ref(&a)).await, 0);
        assert_eq!(db.ttl(&a).await, Ttl::Missing);
        assert_eq!(
            db.set(&a, b"123").await,
            Err(StorageError::MemoryLimitExceeded)
        );
        assert_eq!(
            db.shards[0].state.lock().await.entries[&a].stamp,
            stamp(u64::MAX, u64::MAX)
        );
        reconcile(&db, 1001, (2, 6, 1)).await;
    })
    .await;
}
