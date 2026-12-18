use super::*;

pub(super) fn configured(count: usize, max_entries: usize, max_payload_bytes: usize) -> Store {
    Store::with_shard_count(
        StorageLimits {
            max_entries,
            max_payload_bytes,
        },
        ShardCount::new(count).unwrap(),
    )
    .unwrap()
}

// Equal-length candidates keep admission budgets independent of the random
// routing seed. Distinct tags give distinct keys even on the same shard.
pub(super) fn key_on(db: &Store, index: usize, tag: u8) -> Bytes {
    for n in 0..=u16::MAX {
        let [hi, lo] = n.to_be_bytes();
        let candidate = [tag, hi, lo];
        if db.shard_index(&candidate) == index {
            let key = Bytes::copy_from_slice(&candidate);
            assert_eq!(db.shard_index(&key), index);
            return key;
        }
    }
    panic!(
        "no key for shard {index} of {} after 65536 candidates",
        db.shards.len()
    );
}

#[test]
fn shard_counts_are_validated_before_lazy_construction() {
    assert_eq!(ShardCount::default().get(), 16);
    assert_eq!(
        Store::new(StorageLimits::default()).unwrap().shards.len(),
        16
    );
    for count in [0, 65, usize::MAX] {
        assert_eq!(ShardCount::new(count), None);
    }
    for count in 1..=64 {
        assert_eq!(ShardCount::new(count).unwrap().get(), count);
        let db = configured(count, usize::MAX, usize::MAX);
        assert_eq!(db.shards.len(), count);
        for shard in &db.shards {
            assert_eq!(shard.state.try_lock().unwrap().entries.capacity(), 0);
        }
    }
}

#[test]
fn routing_is_stable_for_equal_binary_slices_and_stays_in_range() {
    for count in [1, 3, 16, 64] {
        let db = configured(count, 1, 1);
        for key in [b"".as_slice(), b"\0", b"K\xff\r\n", b"k\xff\r\n"] {
            let index = db.shard_index(key);
            assert!(index < count);
            if count == 1 {
                assert_eq!(index, 0);
            }
            let copy = Bytes::copy_from_slice(key);
            for _ in 0..8 {
                assert_eq!(db.shard_index(&copy), index);
            }
        }
    }
}

#[tokio::test]
async fn duplicate_and_collocated_keys_lock_each_shard_once_including_bit_63() {
    within(async {
        let db = configured(64, 3, 9);
        let a = key_on(&db, 63, 0);
        let b = key_on(&db, 0, 1);
        let c = key_on(&db, 63, 2);
        for key in [&a, &b, &c] {
            db.set(key, b"").await.unwrap();
        }
        let keys = [a.clone(), b, c, a];
        let mask = db.shard_mask(&keys);
        assert_eq!(mask, (1u64 << 63) | 1);
        {
            let guards = db.lock_shards(mask).await;
            assert_eq!(guards.iter().flatten().count(), 2);
            assert!(guards[0].is_some() && guards[63].is_some());
        }
        assert_eq!(db.exists(&keys).await, 4);
        assert_eq!(db.del(&keys).await, 3);
        assert_eq!(db.del(&keys).await, 0);
        check_usage(&db, 0, 0).await;
    })
    .await;
}

#[tokio::test]
async fn held_shard_excludes_collocated_reads_but_other_reads_and_size_progress() {
    within(async {
        let db = configured(3, 2, 8);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 2, 2);
        db.set(&a, b"a").await.unwrap();
        db.set(&b, b"b").await.unwrap();

        // Keep the blocker live until both unrelated observations complete.
        let guard = db.shards[0].state.lock().await;
        let mut blocked = std::pin::pin!(db.get(&a));
        assert!(
            blocked
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert_eq!(db.get(&b).await, Some("b".into()));
        assert_eq!(db.dbsize().await, 2);
        drop(guard);
        assert_eq!(blocked.await, Some("a".into()));
        check_usage(&db, 2, 8).await;
    })
    .await;
}

#[tokio::test]
async fn held_shard_does_not_block_an_independent_insert() {
    within(async {
        let db = configured(16, 2, 8);
        let a = key_on(&db, 1, 1);
        let b = key_on(&db, 9, 2);
        let guard = db.shards[1].state.lock().await;
        let mut blocked = std::pin::pin!(db.set(&a, b"a"));
        assert!(
            blocked
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        db.set(&b, b"b").await.unwrap();
        assert_eq!(db.get(&b).await, Some("b".into()));
        assert_eq!(db.dbsize().await, 1);
        drop(guard);
        blocked.await.unwrap();
        check_usage(&db, 2, 8).await;
    })
    .await;
}

#[tokio::test]
async fn accounting_blocks_writes_but_get_and_exists_need_only_shards() {
    within(async {
        let db = configured(3, 2, 8);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 2, 2);
        db.set(&a, b"a").await.unwrap();
        let keys = [a.clone(), b.clone(), a.clone()];
        let mut write = std::pin::pin!(db.set(&b, b"b"));
        {
            // Deliberately block accounting. Only poll once or inspect with
            // try_lock here, never await a shard while controlling accounting.
            let _accounting = db.accounting.lock().await;
            let mut cx = Context::from_waker(Waker::noop());
            assert_eq!(
                std::pin::pin!(db.get(&a)).as_mut().poll(&mut cx),
                std::task::Poll::Ready(Some("a".into()))
            );
            assert_eq!(
                std::pin::pin!(db.exists(&keys)).as_mut().poll(&mut cx),
                std::task::Poll::Ready(2)
            );
            assert!(write.as_mut().poll(&mut cx).is_pending());
            assert!(db.shards[2].state.try_lock().is_err());
        }
        write.await.unwrap();
        check_usage(&db, 2, 8).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn distinct_shards_compete_for_global_capacity_with_entry_error_first() {
    within(async {
        for (entries, bytes, expected) in [
            (1, 8, StorageError::EntryLimitExceeded),
            (2, 4, StorageError::PayloadLimitExceeded),
            (1, 4, StorageError::EntryLimitExceeded),
        ] {
            let db = Arc::new(configured(16, entries, bytes));
            let keys = [key_on(&db, 0, 1), key_on(&db, 15, 2)];
            let results = race(&db, 2, |db, id| {
                let key = keys[usize::from(id)].clone();
                async move { db.set(&key, b"v").await }
            })
            .await;
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
            for (key, result) in keys.iter().zip(results) {
                if let Err(error) = result {
                    assert_eq!(error, expected);
                    assert_eq!(db.get(key).await, None);
                } else {
                    assert_eq!(db.get(key).await, Some("v".into()));
                }
            }
            check_usage(&db, 1, 4).await;
        }
    })
    .await;
}

#[tokio::test]
async fn initial_rejection_precedes_map_growth_on_an_empty_shard() {
    within(async {
        let db = configured(3, 1, 4);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 2, 2);
        db.set(&a, b"a").await.unwrap();
        assert_eq!(
            db.set(&b, b"b").await,
            Err(StorageError::EntryLimitExceeded)
        );
        assert_eq!(db.shards[2].state.try_lock().unwrap().entries.capacity(), 0);
        assert_eq!(db.get(&a).await, Some("a".into()));
        assert_eq!(db.get(&b).await, None);
        check_usage(&db, 1, 4).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn growth_competes_with_insertion_and_shrink_releases_exact_bytes() {
    within(async {
        let db = Arc::new(configured(3, 2, 8));
        let a = key_on(&db, 1, 1);
        let b = key_on(&db, 2, 2);
        db.set(&a, b"a").await.unwrap();
        let results = race(&db, 2, |db, id| {
            let (key, value) = if id == 0 {
                (a.clone(), b"grown".as_slice())
            } else {
                (b.clone(), b"b".as_slice())
            };
            async move { db.set(&key, value).await }
        })
        .await;
        let rejected = Err(StorageError::PayloadLimitExceeded);
        if results[0].is_ok() {
            assert_eq!(results[1], rejected);
            assert_eq!(db.get(&a).await, Some("grown".into()));
            assert_eq!(db.get(&b).await, None);
            check_usage(&db, 1, 8).await;
        } else {
            assert_eq!(results, [rejected, Ok(())]);
            assert_eq!(db.get(&a).await, Some("a".into()));
            assert_eq!(db.get(&b).await, Some("b".into()));
            check_usage(&db, 2, 8).await;
            assert_eq!(db.del(std::slice::from_ref(&b)).await, 1);
            db.set(&a, b"grown").await.unwrap();
        }
        db.set(&a, b"a").await.unwrap();
        check_usage(&db, 1, 4).await;
        db.set(&b, b"b").await.unwrap();
        assert_eq!(db.set(&a, b"aa").await, rejected);
        assert_eq!(db.get(&a).await, Some("a".into()));
        check_usage(&db, 2, 8).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_shard_delete_is_one_transition_for_exists_and_dbsize() {
    within(async {
        let db = Arc::new(configured(16, 2, 8));
        let a = key_on(&db, 2, 1);
        let b = key_on(&db, 14, 2);
        db.set(&a, b"a").await.unwrap();
        db.set(&b, b"b").await.unwrap();
        let keys = [b.clone(), a, b];
        let counts = race(&db, 3, |db, id| {
            let keys = keys.clone();
            async move {
                match id {
                    0 => db.del(&keys).await,
                    1 => db.exists(&keys).await,
                    _ => db.dbsize().await,
                }
            }
        })
        .await;
        assert_eq!(counts[0], 2);
        assert!(matches!(counts[1], 0 | 3));
        assert!(matches!(counts[2], 0 | 2));
        assert_eq!(db.exists(&keys).await, 0);
        check_usage(&db, 0, 0).await;
    })
    .await;
}
