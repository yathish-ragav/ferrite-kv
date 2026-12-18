use super::*;

fn work(shards: usize, accounting: usize, inspected: usize, removed: usize) -> MaintenanceStats {
    MaintenanceStats {
        shard_attempts: shards,
        accounting_attempts: accounting,
        inspected,
        removed,
    }
}

async fn assign(db: &Store, key: &[u8], seconds: i64) {
    db.set(key, b"v").await.unwrap();
    assert_eq!(db.expire(key, seconds).await, Ok(true));
}

fn order(db: &Store, index: usize) -> Vec<u8> {
    ring(&db.shards[index].state.try_lock().unwrap())
        .iter()
        .map(|key| key[0])
        .collect()
}

#[tokio::test]
async fn visits_distinct_shards_in_rotation_for_every_topology() {
    within(async {
        for count in 1..=64 {
            let (db, clock) = timed(count, count, 4 * count);
            let mut driver = db.expiration_maintenance();
            for index in 0..count {
                assign(&db, &key_on(&db, index, 0), 1).await;
            }
            clock.set(1001);
            let attempts = count.min(8);
            let mut remaining = count;
            while remaining > 0 {
                let due = remaining.min(attempts);
                let reads = clock.reads();
                assert_eq!(driver.cycle(), work(attempts, due, due, due));
                assert_eq!(clock.reads() - reads, due);
                remaining -= due;
                for index in 0..count {
                    assert_eq!(order(&db, index).is_empty(), index < count - remaining);
                }
                reconcile(&db, 1001, (remaining, 4 * remaining, remaining)).await;
            }
            assert_eq!(driver.cycle(), work(attempts, 0, 0, 0));
        }
    })
    .await;
}

#[tokio::test]
async fn full_live_and_expired_budgets_use_one_sample_per_shard() {
    within(async {
        let (db, clock) = timed(8, 72, 288);
        let mut driver = db.expiration_maintenance();
        for index in 0..8 {
            for tag in 0..9 {
                assign(&db, &key_on(&db, index, tag), 1).await;
            }
        }
        clock.set(1000);
        let reads = clock.reads();
        assert_eq!(driver.cycle(), work(8, 8, 32, 0));
        assert_eq!(clock.reads() - reads, 8);
        for index in 0..8 {
            assert_eq!(order(&db, index), [4, 5, 6, 7, 8, 0, 1, 2, 3]);
        }
        reconcile(&db, 1000, (72, 288, 72)).await;

        clock.advance(1);
        for (removed, remaining, tags) in [
            (32, 40, &[8, 0, 1, 2, 3][..]),
            (32, 8, &[3][..]),
            (8, 0, &[][..]),
        ] {
            let reads = clock.reads();
            assert_eq!(driver.cycle(), work(8, 8, removed, removed));
            assert_eq!(clock.reads() - reads, 8);
            for index in 0..8 {
                assert_eq!(order(&db, index), tags);
            }
            reconcile(&db, 1001, (remaining, 4 * remaining, remaining)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn sparse_shard_inspects_only_the_initial_volatile_list() {
    within(async {
        let (db, clock) = timed(1, 4096, 8192);
        let keys: Vec<_> = (0..4096u16)
            .map(|n| Bytes::copy_from_slice(&n.to_be_bytes()))
            .collect();
        for key in &keys {
            db.set(key, b"").await.unwrap();
        }
        assert_eq!(db.del(&keys).await, keys.len());
        assert!(db.shards[0].state.try_lock().unwrap().entries.capacity() > 1000);

        let mut driver = db.expiration_maintenance();
        db.set(b"p", b"permanent").await.unwrap();
        assert_eq!(driver.cycle(), work(1, 0, 0, 0));
        assign(&db, b"a", 1).await;
        assign(&db, b"b", 2).await;
        clock.set(1001);
        assert_eq!(driver.cycle(), work(1, 1, 2, 1));
        assert_eq!(order(&db, 0), b"b");
        reconcile(&db, 1001, (2, 12, 1)).await;
        clock.set(2000);
        assert_eq!(driver.cycle(), work(1, 1, 1, 0));
        assert_eq!(db.ttl(b"b").await, RemainingMillis(0));
        clock.advance(1);
        assert_eq!(driver.cycle(), work(1, 1, 1, 1));
        assert_eq!(driver.cycle(), work(1, 0, 0, 0));
        reconcile(&db, 2001, (1, 10, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn cursor_survives_foreground_edits_and_rechecks_current_deadlines() {
    within(async {
        let (db, clock) = timed(1, 8, 32);
        for &tag in b"abcdefg" {
            assign(&db, &[tag], 1).await;
        }
        let mut driver = db.expiration_maintenance();
        assert_eq!(driver.cycle(), work(1, 1, 4, 0));
        assert_eq!(order(&db, 0), b"efgabcd");

        clock.set(1000);
        for seconds in 1..=1000 {
            assert_eq!(db.expire(b"f", seconds).await, Ok(true));
        }
        assert_eq!(order(&db, 0), b"efgabcd");
        db.set(b"e", b"new").await.unwrap();
        assert_eq!(order(&db, 0), b"fgabcd");
        assert_eq!(db.del(&["g".into()]).await, 1);
        assign(&db, b"g", 3).await;
        assign(&db, b"h", 3).await;
        assert_eq!(order(&db, 0), b"fabcdgh");
        reconcile(&db, 1000, (8, 18, 7)).await;

        clock.advance(1);
        assert_eq!(driver.cycle(), work(1, 1, 4, 3));
        assert_eq!(order(&db, 0), b"dghf");
        reconcile(&db, 1001, (5, 12, 4)).await;
        assert_eq!(driver.cycle(), work(1, 1, 4, 1));
        assert_eq!(order(&db, 0), b"ghf");
        assert_eq!(db.get(b"e").await.unwrap(), "new");
        assert_eq!(db.ttl(b"g").await, RemainingMillis(2999));
        assert_eq!(db.ttl(b"f").await, RemainingMillis(999999));
        reconcile(&db, 1001, (4, 10, 3)).await;
    })
    .await;
}

#[tokio::test]
async fn contention_skips_without_sampling_and_rotation_continues() {
    within(async {
        let (db, clock) = timed(16, 3, 12);
        let mut driver = db.expiration_maintenance();
        for index in [0, 1, 15] {
            assign(&db, &key_on(&db, index, 1), 1).await;
        }
        let reads = clock.reads();
        let held = db.shards[0].state.try_lock().unwrap();
        clock.set(1001);
        assert_eq!(driver.cycle(), work(8, 1, 1, 1));
        assert_eq!(clock.reads() - reads, 1);
        drop(held);
        assert_eq!(order(&db, 0), [1]);
        assert!(order(&db, 1).is_empty());

        let held = db.accounting.try_lock().unwrap();
        assert_eq!(driver.cycle(), work(8, 1, 0, 0));
        assert_eq!(clock.reads() - reads, 1);
        drop(held);
        assert_eq!(order(&db, 15), [1]);
        reconcile(&db, 1001, (2, 8, 2)).await;
        assert_eq!(driver.cycle(), work(8, 1, 1, 1));
        assert!(order(&db, 0).is_empty());
        assert_eq!(order(&db, 15), [1]);
        assert_eq!(driver.cycle(), work(8, 1, 1, 1));
        reconcile(&db, 1001, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn failed_samples_preserve_charges_even_when_the_floor_exceeds_deadlines() {
    within(async {
        let (db, clock) = timed(3, 6, 24);
        let mut driver = db.expiration_maintenance();
        for index in 0..3 {
            for tag in 0..2 {
                assign(&db, &key_on(&db, index, tag), 1).await;
            }
        }
        clock.set(1001);
        assert_eq!(db.dbsize().await, 0);
        clock.failed.store(true, SeqCst);
        let reads = clock.reads();
        assert_eq!(driver.cycle(), work(3, 3, 0, 0));
        assert_eq!(clock.reads() - reads, 3);
        for index in 0..3 {
            assert_eq!(order(&db, index), [0, 1]);
        }
        assert!(driver.take_clock_failure());
        assert!(!driver.take_clock_failure());
        reconcile(&db, 1001, (6, 24, 6)).await;
        clock.failed.store(false, SeqCst);
        clock.set(0);
        assert_eq!(driver.cycle(), work(3, 3, 6, 6));
        // The foreground DBSIZE failure survives a successful cycle.
        assert!(driver.take_clock_failure());
        assert!(!driver.take_clock_failure());
        reconcile(&db, 1001, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn one_failed_sample_skips_only_its_shard() {
    struct Readings(AtomicUsize);
    impl Clock for Readings {
        fn unix_ms(&self) -> Option<u64> {
            match self.0.fetch_add(1, SeqCst) {
                0..=2 => Some(0), // Assign all three deadlines at the same time.
                3 => Some(1000),
                4 => None,
                _ => Some(1001),
            }
        }
    }
    within(async {
        let db = Store::with_clock(
            StorageLimits::default(),
            ShardCount::new(3).unwrap(),
            Readings(AtomicUsize::new(0)),
        )
        .unwrap();
        for index in 0..3 {
            assign(&db, &key_on(&db, index, 1), 1).await;
        }
        let mut driver = db.expiration_maintenance();
        assert_eq!(driver.cycle(), work(3, 3, 2, 1));
        assert!(driver.take_clock_failure());
        assert_eq!(order(&db, 0), [1]);
        assert_eq!(order(&db, 1), [1]);
        assert!(order(&db, 2).is_empty());
        reconcile(&db, 1001, (2, 8, 2)).await;
        assert_eq!(driver.cycle(), work(3, 2, 2, 2));
        assert!(!driver.take_clock_failure());
        reconcile(&db, 1001, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn cleanup_releases_both_admission_limits_exactly_once() {
    within(async {
        for (slots, bytes, error) in [
            (1, 8, StorageError::EntryLimitExceeded),
            (2, 4, StorageError::PayloadLimitExceeded),
            (1, 4, StorageError::EntryLimitExceeded),
        ] {
            let (db, clock) = timed(3, slots, bytes);
            let old = key_on(&db, 0, 0);
            let new = key_on(&db, 2, 1);
            assign(&db, &old, 1).await;
            clock.set(1001);
            assert_eq!(db.dbsize().await, 0);
            assert_eq!(db.set(&new, b"v").await, Err(error));
            let mut driver = db.expiration_maintenance();
            assert_eq!(driver.cycle(), work(3, 1, 1, 1));
            assert_eq!(db.del(&[old]).await, 0);
            db.set(&new, b"v").await.unwrap();
            assert_eq!(driver.cycle(), work(3, 0, 0, 0));
            reconcile(&db, 1001, (1, 4, 0)).await;
        }
    })
    .await;
}
