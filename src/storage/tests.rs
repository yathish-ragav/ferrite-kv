use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use tokio::sync::Barrier;
use tokio::time::timeout;

use super::*;

mod adversarial;
mod concurrency;
mod eviction;
mod expiration;
mod memory;
mod reliability;
mod sharding;

fn store(max_entries: usize, max_payload_bytes: usize) -> Store {
    Store::new(StorageLimits {
        max_entries,
        max_payload_bytes,
    })
    .unwrap()
}

async fn within(test: impl Future<Output = ()>) {
    timeout(Duration::from_secs(5), test)
        .await
        .expect("storage test timed out");
}

// After competitors finish, compare public size and both committed counters
// against the actual contents. Take accounting last, even in test code.
async fn check_usage(store: &Store, entries: usize, bytes: usize) {
    assert_eq!(store.dbsize().await, entries);
    let mask = u64::MAX >> (MAX_SHARD_COUNT - store.shards.len());
    let guards = store.lock_shards(mask).await;
    let usage = store.accounting.lock().await;
    let mut actual_entries = 0;
    let mut actual_bytes = 0;
    for (i, guard) in guards[..store.shards.len()].iter().enumerate() {
        for (key, entry) in &guard.as_ref().unwrap().entries {
            assert_eq!(store.shard_index(key), i);
            // Check the placement rule independently of the routing helper.
            let hash = store.routing.hash_one(key.as_ref());
            assert_eq!(hash % store.shards.len() as u64, i as u64);
            actual_entries += 1;
            actual_bytes += key.len() + entry.value.len();
        }
    }
    assert_eq!(usage.entries, actual_entries);
    assert_eq!(actual_entries, entries);
    assert_eq!(usage.payload_bytes, actual_bytes);
    assert_eq!(actual_bytes, bytes);
    assert!(actual_bytes <= store.limits.max_payload_bytes);
    assert!(entries <= store.limits.max_entries);
}

#[test]
fn defaults_and_limit_validation() {
    let limits = StorageLimits::default();
    assert_eq!(limits.max_entries, 100_000);
    assert_eq!(limits.max_payload_bytes, 67_108_864);
    assert!(Store::new(limits).is_ok());
    for (max_entries, max_payload_bytes) in [(0, 1), (1, 0), (0, 0)] {
        assert!(matches!(
            Store::new(StorageLimits {
                max_entries,
                max_payload_bytes
            }),
            Err(StorageError::InvalidLimits)
        ));
    }
}

#[test]
fn admission_checks_overflow_without_allocating_the_limit() {
    let db = store(usize::MAX, usize::MAX);
    assert_eq!(db.admit_bytes(usize::MAX - 1, 1), Ok(usize::MAX));
    assert_eq!(db.admit_bytes(usize::MAX, 0), Ok(usize::MAX));
    assert_eq!(
        db.admit_bytes(usize::MAX, 1),
        Err(StorageError::PayloadLimitExceeded)
    );
}

#[tokio::test]
async fn empty_database_and_independent_instances() {
    within(async {
        let first = store(1, 2);
        let second = store(1, 2);
        check_usage(&first, 0, 0).await;
        assert_eq!(first.get(b"k").await, None);
        first.set(b"k", b"v").await.unwrap();
        assert_eq!(first.get(b"k").await, Some("v".into()));
        assert_eq!(second.get(b"k").await, None);
        check_usage(&first, 1, 2).await;
        check_usage(&second, 0, 0).await;
    })
    .await;
}

#[tokio::test]
async fn binary_keys_and_values_preserve_case_and_all_bytes() {
    within(async {
        let db = store(2, 20);
        let key = Bytes::from_static(b"K\0\xff\r\n");
        let other = Bytes::from_static(b"k\0\xff\r\n");
        let value = Bytes::from_static(b"\xfe\r\n\0");
        db.set(&key, &value).await.unwrap();
        assert_eq!(db.get(&other).await, None);
        db.set(&other, b"").await.unwrap();
        assert_eq!(db.get(&key).await, Some(value));
        assert_eq!(db.get(&other).await, Some(Bytes::new()));
        check_usage(&db, 2, 14).await;
        assert_eq!(db.del(&[key]).await, 1);
        assert_eq!(db.exists(&[other]).await, 1);
        check_usage(&db, 1, 5).await;
    })
    .await;
}

#[tokio::test]
async fn empty_pair_consumes_an_entry_even_with_bytes_available() {
    within(async {
        let db = store(1, 2);
        db.set(b"", b"").await.unwrap();
        assert_eq!(db.get(b"").await, Some(Bytes::new()));
        assert_eq!(
            db.set(b"k", b"").await,
            Err(StorageError::EntryLimitExceeded)
        );
        assert_eq!(db.get(b"k").await, None);
        check_usage(&db, 1, 0).await;
        db.set(b"", b"xy").await.unwrap();
        check_usage(&db, 1, 2).await;
        assert_eq!(db.del(&[Bytes::new()]).await, 1);
        assert_eq!(db.get(b"").await, None);
        db.set(b"k", b"v").await.unwrap();
        check_usage(&db, 1, 2).await;
    })
    .await;
}

#[tokio::test]
async fn empty_and_missing_key_lists_are_noops() {
    within(async {
        let db = store(2, 4);
        db.set(b"a", b"1").await.unwrap();
        for keys in [vec![], vec!["absent".into(), "absent".into()]] {
            assert_eq!(db.exists(&keys).await, 0);
            assert_eq!(db.del(&keys).await, 0);
        }
        assert_eq!(db.get(b"a").await, Some("1".into()));
        check_usage(&db, 1, 2).await;
    })
    .await;
}

#[tokio::test]
async fn exists_counts_occurrences_and_del_releases_each_charge_once() {
    within(async {
        let db = store(3, 9);
        db.set(b"a", b"1").await.unwrap();
        db.set(b"bb", b"22").await.unwrap();
        db.set(b"c", b"33").await.unwrap();
        check_usage(&db, 3, 9).await;
        let keys = ["a".into(), "missing".into(), "bb".into(), "a".into()];
        assert_eq!(db.exists(&keys).await, 3);
        assert_eq!(db.del(&keys).await, 2);
        assert_eq!(db.del(&keys).await, 0);
        assert_eq!(db.exists(&keys).await, 0);
        assert_eq!(db.get(b"c").await, Some("33".into()));
        check_usage(&db, 1, 3).await;
        db.set(b"new", b"123").await.unwrap();
        check_usage(&db, 2, 9).await;
        assert_eq!(
            db.set(b"x", b"").await,
            Err(StorageError::PayloadLimitExceeded)
        );
    })
    .await;
}

#[tokio::test]
async fn payload_limit_charges_keys_and_values_independently_of_entry_limit() {
    within(async {
        let db = store(4, 5);
        db.set(b"a", b"1").await.unwrap();
        assert_eq!(
            db.set(b"long", b"").await,
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(
            db.set(b"bb", b"22").await,
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(db.get(b"long").await, None);
        assert_eq!(db.get(b"bb").await, None);
        assert_eq!(db.get(b"a").await, Some("1".into()));
        check_usage(&db, 1, 2).await;
        db.set(b"bb", b"2").await.unwrap();
        db.set(b"", b"").await.unwrap();
        check_usage(&db, 3, 5).await;
    })
    .await;
}

#[tokio::test]
async fn overwrites_charge_only_the_new_value_and_rejections_preserve_state() {
    within(async {
        let db = store(2, 6);
        db.set(b"x", b"1").await.unwrap();
        db.set(b"k", b"a").await.unwrap();
        check_usage(&db, 2, 4).await;
        db.set(b"k", b"abc").await.unwrap();
        check_usage(&db, 2, 6).await;
        assert_eq!(
            db.set(b"k", b"abcd").await,
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(db.get(b"k").await, Some("abc".into()));
        check_usage(&db, 2, 6).await;
        db.set(b"k", b"xyz").await.unwrap();
        assert_eq!(db.get(b"k").await, Some("xyz".into()));
        check_usage(&db, 2, 6).await;
        db.set(b"k", b"").await.unwrap();
        assert_eq!(db.get(b"k").await, Some(Bytes::new()));
        check_usage(&db, 2, 3).await;
        db.set(b"x", b"1234").await.unwrap();
        check_usage(&db, 2, 6).await;
    })
    .await;
}

#[tokio::test]
async fn external_slices_release_their_large_owner_on_insert_and_overwrite() {
    within(async {
        let db = store(1, 3);
        for &byte in b"ab" {
            let mut data = vec![byte; 1024 * 1024];
            data[42] = b'k';
            let owner: Arc<[u8]> = data.into();
            let weak = Arc::downgrade(&owner);
            {
                let backing = Bytes::from_owner(owner);
                let key = backing.slice(42..43);
                let value = backing.slice(900_000..900_002);
                db.set(&key, &value).await.unwrap();
                assert!(weak.upgrade().is_some());
            }
            assert!(weak.upgrade().is_none());
            assert_eq!(db.get(b"k").await.unwrap().as_ref(), &[byte; 2]);
            check_usage(&db, 1, 3).await;
        }
    })
    .await;
}

#[tokio::test]
async fn get_shares_the_stored_value_and_snapshots_survive_replacement_and_deletion() {
    within(async {
        let db = store(1, 4);
        db.set(b"k", b"old").await.unwrap();
        let old = db.get(b"k").await.unwrap();
        let shard = &db.shards[db.shard_index(b"k")];
        let key_ptr = {
            let state = shard.state.lock().await;
            let (key, entry) = state.entries.get_key_value(b"k".as_slice()).unwrap();
            assert_eq!(entry.value.as_ptr(), old.as_ptr());
            key.as_ptr()
        };
        db.set(b"k", b"new").await.unwrap();
        {
            let state = shard.state.lock().await;
            let (key, _) = state.entries.get_key_value(b"k".as_slice()).unwrap();
            assert_eq!(key.as_ptr(), key_ptr);
        }
        let new = db.get(b"k").await.unwrap();
        assert_eq!(db.del(&["k".into()]).await, 1);
        assert_eq!(old, "old");
        assert_eq!(new, "new");
        check_usage(&db, 0, 0).await;
    })
    .await;
}

// Start all tasks at the same barrier and collect results in argument order.
async fn race<F>(
    db: &Arc<Store>,
    count: u8,
    operation: impl Fn(Arc<Store>, u8) -> F,
) -> Vec<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let barrier = Arc::new(Barrier::new(usize::from(count)));
    let mut tasks = Vec::new();
    for id in 0..count {
        let barrier = Arc::clone(&barrier);
        let future = operation(Arc::clone(db), id);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            future.await
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    results
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_distinct_writes_all_survive() {
    within(async {
        let db = Arc::new(store(16, 32));
        race(&db, 16, |db, id| async move {
            db.set(&[id], &[id]).await.unwrap();
        })
        .await;
        for id in 0..16 {
            assert_eq!(db.get(&[id]).await.unwrap().as_ref(), &[id]);
        }
        check_usage(&db, 16, 32).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_replacements_yield_only_complete_snapshots() {
    within(async {
        let db = Arc::new(store(1, 4097));
        let snapshots = race(&db, 8, |db, id| async move {
            db.set(b"k", &[id; 4096]).await.unwrap();
            db.get(b"k").await.unwrap()
        })
        .await;
        for snapshot in snapshots {
            assert!((0..8).any(|id| snapshot.as_ref() == [id; 4096]));
        }
        check_usage(&db, 1, 4097).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_writers_compete_for_one_remaining_slot_or_payload_charge() {
    within(async {
        for (entries, bytes, rejection) in [
            (2, 100, StorageError::EntryLimitExceeded),
            (100, 4, StorageError::PayloadLimitExceeded),
        ] {
            let db = Arc::new(store(entries, bytes));
            db.set(b"a", b"1").await.unwrap();
            let results = race(&db, 8, |db, id| async move { db.set(&[id], b"v").await }).await;
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
            for (id, result) in (0..8).zip(results) {
                let expected = match result {
                    Ok(()) => Some("v".into()),
                    Err(error) => {
                        assert_eq!(error, rejection);
                        None
                    }
                };
                assert_eq!(db.get(&[id]).await, expected);
            }
            assert_eq!(db.get(b"a").await, Some("1".into()));
            check_usage(&db, 2, 4).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reversed_deletions_and_readers_observe_whole_batches() {
    within(async {
        let db = Arc::new(store(2, 4));
        db.set(b"a", b"1").await.unwrap();
        db.set(b"b", b"2").await.unwrap();
        let counts = race(&db, 4, |db, id| async move {
            match id {
                0 => db.del(&["a".into(), "b".into()]).await,
                1 => db.del(&["b".into(), "a".into()]).await,
                2 => db.exists(&["a".into(), "b".into()]).await,
                _ => db.dbsize().await,
            }
        })
        .await;
        assert!(matches!(&counts[..2], [0, 2] | [2, 0]));
        assert!(matches!(counts[2], 0 | 2));
        assert!(matches!(counts[3], 0 | 2));
        check_usage(&db, 0, 0).await;
        db.set(b"full", b"").await.unwrap();
        check_usage(&db, 1, 4).await;
    })
    .await;
}

// Poll once while the test holds the first required shard, then drop the waiter.
fn cancel_waiter(future: impl Future) {
    let mut future = std::pin::pin!(future);
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[tokio::test]
async fn cancelling_queued_mutations_preserves_all_entries_and_capacity() {
    within(async {
        let db = store(3, 6);
        db.set(b"a", b"1").await.unwrap();
        db.set(b"b", b"2").await.unwrap();
        {
            let mask = db.shard_mask(&["a".into(), "b".into(), "c".into()]);
            let _guards = db.lock_shards(mask).await;
            cancel_waiter(db.set(b"c", b"3"));
            cancel_waiter(db.set(b"a", b"xyz"));
            cancel_waiter(db.del(&["a".into(), "b".into()]));
        }
        assert_eq!(db.get(b"a").await, Some("1".into()));
        assert_eq!(db.get(b"b").await, Some("2".into()));
        assert_eq!(db.get(b"c").await, None);
        check_usage(&db, 2, 4).await;
        db.set(b"c", b"3").await.unwrap();
        check_usage(&db, 3, 6).await;
    })
    .await;
}

// Keep the lock private. Poll the real connection here so the test controls
// exactly when its pending SET can acquire the mutex.
#[tokio::test]
async fn tcp_shutdown_cancels_waiting_set_but_preserves_applied_set() {
    use crate::config::ServerConfig;
    use crate::server::connection::handle_connection;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;

    enum Shutdown {
        WhileLocked,
        WithLockReady,
        AfterApplication,
    }

    within(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        for when in [
            Shutdown::WhileLocked,
            Shutdown::WithLockReady,
            Shutdown::AfterApplication,
        ] {
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let set = b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n";
            client.write_all(set).await.unwrap();
            let mut peek = [0; 64];
            while stream.peek(&mut peek).await.unwrap() < set.len() {
                tokio::task::yield_now().await;
            }

            let config = ServerConfig::default();
            let db = Arc::new(
                Store::with_shard_count(config.storage_limits, config.storage_shards).unwrap(),
            );
            let shard = &db.shards[db.shard_index(b"k")];
            let guard = shard.state.lock().await;
            let (stop, receiver) = watch::channel(false);
            let mut handler =
                std::pin::pin!(handle_connection(stream, config, Arc::clone(&db), receiver));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(handler.as_mut().poll(&mut cx).is_pending());

            if matches!(when, Shutdown::WhileLocked) {
                stop.send(true).unwrap();
                handler.await;
                drop(guard);
            } else {
                drop(guard);
                // The FIFO mutex reserved the released permit for the handler.
                assert!(shard.state.try_lock().is_err(), "SET was not queued");
                if matches!(when, Shutdown::AfterApplication) {
                    assert!(handler.as_mut().poll(&mut cx).is_pending());
                    assert_eq!(db.get(b"k").await, Some("v".into()));
                }
                stop.send(true).unwrap();
                handler.await;
            }

            if matches!(when, Shutdown::AfterApplication) {
                // The client has not read a reply. Application is independent.
                assert_eq!(db.get(b"k").await, Some("v".into()));
                check_usage(&db, 1, 2).await;
            } else {
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                check_usage(&db, 0, 0).await;
                db.set(b"k", b"later").await.unwrap();
            }
        }
    })
    .await;
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn integrated_store(
    limits: StorageLimits,
    policy: MemoryPolicy,
    clock: impl Clock + 'static,
) -> Store {
    let mut store =
        Store::with_clock_and_policy(limits, ShardCount::new(1).unwrap(), clock, policy, true)
            .unwrap();
    if let Some(index) = &mut store.shards[0].state.get_mut().index {
        index.sampler.script = Some([0, u64::MAX, 3, 3, 1]);
    }
    store
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) async fn integrated_snapshot(
    store: &Store,
    now: u64,
    expected: &exclusive::tests::Residents,
) {
    let payload = expected.iter().map(|(k, (v, _))| k.len() + v.len()).sum();
    let volatile = expected
        .values()
        .filter(|(_, deadline)| deadline.is_some())
        .count();
    expiration::reconcile(store, now, (expected.len(), payload, volatile)).await;
    let state = store.shards[0].state.lock().await;
    let actual: exclusive::tests::Residents = state
        .entries
        .iter()
        .map(|(k, entry)| {
            (
                k.to_vec(),
                (
                    entry.value.to_vec(),
                    entry.expiration.as_ref().map(|e| e.deadline),
                ),
            )
        })
        .collect();
    assert_eq!(&actual, expected);
    if let Some(index) = &state.index {
        assert_eq!(index.sampler.nonce, 4); // two committed two-candidate rounds
        assert_eq!(index.sampler.draws.get(), 8); // two admission passes each
    }
}
