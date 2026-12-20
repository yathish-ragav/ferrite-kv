use super::super::expiration::{reconcile, timed};
use super::*;
use Ttl::*;

#[tokio::test]
async fn size_drops_accounting_and_observes_only_the_final_snapshot() {
    within(async {
        let (db, clock) = timed(64, 3, 12);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 63, 2);
        db.set(&a, b"v").await.unwrap();
        db.set(&b, b"v").await.unwrap();
        let low = &db.shards[0].state;
        let high = &db.shards[63].state;
        let gate = low.try_lock().unwrap();
        assert_eq!(ready(pin!(db.dbsize())), 2);
        assert_eq!(clock.reads(), 0);
        // First assignment forces subsequent DBSIZE onto the slow path.
        assert_eq!(ready(pin!(db.expire(&b, 1))), Ok(true));
        let mut size = pin!(db.dbsize());
        pending(size.as_mut());
        assert!(db.accounting.try_lock().is_ok());
        // Change both R and V while DBSIZE is waiting on its first shard.
        assert_eq!(ready(pin!(db.del(std::slice::from_ref(&b)))), 1);
        handoff(low, gate);
        assert_eq!(ready(size), 1);

        db.set(&b, b"v").await.unwrap();
        assert_eq!(db.expire(&a, 1).await, Ok(true));
        assert_eq!(db.expire(&b, 1).await, Ok(true));
        let before = clock.reads();
        let gate = high.try_lock().unwrap();
        let mut size = pin!(db.dbsize());
        pending(size.as_mut());
        assert!(low.try_lock().is_err());
        assert!(db.accounting.try_lock().is_ok());
        assert_eq!(clock.reads(), before);
        clock.set(1001);
        handoff(high, gate);
        assert_eq!(ready(size), 0);
        assert_eq!(clock.reads(), before + 1);
        reconcile(&db, 1001, (2, 8, 2)).await;
    })
    .await;
}

#[tokio::test]
async fn atomic_batch_and_slow_size_in_both_orders() {
    within(async {
        for delete_first in [false, true] {
            let (db, _) = timed(3, 2, 8);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 2, 2);
            for key in [&a, &b] {
                db.set(key, b"v").await.unwrap();
                assert_eq!(db.expire(key, 1).await, Ok(true));
            }
            let keys = [b.clone(), a, b];
            let gate = db.shards[0].state.try_lock().unwrap();
            let mut size = pin!(db.dbsize());
            let mut deletion = pin!(db.del(&keys));
            if delete_first {
                pending(deletion.as_mut());
                pending(size.as_mut());
                drop(gate);
                assert_eq!(ready(deletion), 2);
                assert_eq!(ready(size), 0);
            } else {
                pending(size.as_mut());
                pending(deletion.as_mut());
                drop(gate);
                assert_eq!(ready(size), 2);
                assert_eq!(ready(deletion), 2);
            }
            reconcile(&db, 0, (0, 0, 0)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn expire_and_batch_decisions_follow_the_last_lock() {
    within(async {
        let (db, clock) = timed(3, 2, 8);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 2, 2);
        db.set(&a, b"v").await.unwrap();
        db.set(&b, b"v").await.unwrap();
        let mut assignment = pin!(db.expire(&a, 1));
        let gate = db.accounting.try_lock().unwrap();
        pending(assignment.as_mut());
        clock.advance(500);
        handoff(&db.accounting, gate);
        assert_eq!(ready(assignment), Ok(true));
        assert_eq!(clock.reads(), 1);
        assert_eq!(db.ttl(&a).await, RemainingMillis(1000));
        assert_eq!(db.expire(&b, 2).await, Ok(true));

        let keys = [b.clone(), a.clone(), a.clone(), b.clone()];
        let high = &db.shards[2].state;
        let gate = high.try_lock().unwrap();
        let mut exists = pin!(db.exists(&keys));
        pending(exists.as_mut());
        clock.set(1501);
        handoff(high, gate);
        assert_eq!(ready(exists), 2);

        let mut renew = pin!(db.expire(&b, 3));
        let gate = db.accounting.try_lock().unwrap();
        pending(renew.as_mut());
        clock.set(2501);
        handoff(&db.accounting, gate);
        assert_eq!(ready(renew), Ok(false));
        reconcile(&db, 2501, (1, 4, 1)).await;

        db.set(&b, b"v").await.unwrap();
        assert_eq!(db.expire(&b, 1).await, Ok(true));
        let mut deletion = pin!(db.del(&keys));
        let gate = db.accounting.try_lock().unwrap();
        pending(deletion.as_mut());
        clock.advance(1001);
        handoff(&db.accounting, gate);
        assert_eq!(ready(deletion), 0);
        reconcile(&db, 3502, (0, 0, 0)).await;
    })
    .await;
}

#[tokio::test]
async fn queued_read_write_delete_and_expire_follow_one_key_order() {
    within(async {
        for reverse in [false, true] {
            let (db, clock) = timed(1, 1, 4);
            db.set(b"k", b"old").await.unwrap();
            assert_eq!(db.expire(b"k", 1).await, Ok(true));
            let keys = ["k".into(), "k".into()];
            let mut get = pin!(db.get(b"k"));
            let mut set = pin!(db.set(b"k", b"new"));
            let mut del = pin!(db.del(&keys));
            let mut expire = pin!(db.expire(b"k", 2));
            let gate = db.shards[0].state.try_lock().unwrap();
            if reverse {
                pending(del.as_mut());
                pending(set.as_mut());
                pending(expire.as_mut());
                pending(get.as_mut());
                clock.set(1001);
                drop(gate);
                assert_eq!(ready(del), 0);
                ready(set).unwrap();
                assert_eq!(ready(expire), Ok(true));
                assert_eq!(ready(get), Some("new".into()));
                assert_eq!(db.ttl(b"k").await, RemainingMillis(2000));
                reconcile(&db, 1001, (1, 4, 1)).await;
            } else {
                pending(get.as_mut());
                pending(expire.as_mut());
                pending(set.as_mut());
                pending(del.as_mut());
                clock.set(1001);
                drop(gate);
                assert_eq!(ready(get), None);
                assert_eq!(ready(expire), Ok(false));
                ready(set).unwrap();
                assert_eq!(ready(del), 1);
                reconcile(&db, 1001, (0, 0, 0)).await;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn overwrite_crosses_deadline_at_either_accounting_wait() {
    within(async {
        for final_check in [false, true] {
            let (db, clock) = timed(1, 1, 4);
            db.set(b"k", b"old").await.unwrap();
            assert_eq!(db.expire(b"k", 1).await, Ok(true));
            let mut set = pin!(db.set(b"k", b"new"));
            let gate = if final_check {
                final_wait(&db, 0, set.as_mut())
            } else {
                let guard = db.accounting.try_lock().unwrap();
                pending(set.as_mut());
                guard
            };
            clock.set(1001);
            handoff(&db.accounting, gate);
            ready(set).unwrap();
            assert_eq!(db.ttl(b"k").await, Permanent);
            assert_eq!(db.get(b"k").await, Some("new".into()));
            assert_eq!(clock.reads(), 1);
            reconcile(&db, 1001, (1, 4, 0)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn competing_commit_consumes_or_frees_capacity_during_volatile_overwrite() {
    within(async {
        for free in [false, true] {
            let (db, clock) = timed(3, 2, 9);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 2, 2);
            db.set(&a, b"a").await.unwrap();
            assert_eq!(db.expire(&a, 1).await, Ok(true));
            if free {
                db.set(&b, b"b").await.unwrap();
                assert_eq!(db.expire(&b, 1).await, Ok(true));
            }
            let mut writer = pin!(db.set(&a, b"aa"));
            let gate = db.accounting.try_lock().unwrap();
            if free {
                // DEL queues between the two checks, releasing its V as well.
                let mut deletion = pin!(db.del(std::slice::from_ref(&b)));
                pending(writer.as_mut());
                pending(deletion.as_mut());
                drop(gate);
                pending(writer.as_mut());
                clock.set(1001);
                assert_eq!(ready(deletion), 0);
                ready(writer).unwrap();
                assert_eq!(db.ttl(&a).await, Permanent);
                reconcile(&db, 1001, (1, 5, 0)).await;
            } else {
                // Both initially fit. The competing five-byte pair commits first.
                let mut other = pin!(db.set(&b, b"bb"));
                pending(other.as_mut());
                pending(writer.as_mut());
                drop(gate);
                pending(other.as_mut());
                pending(writer.as_mut());
                clock.set(1001);
                ready(other).unwrap();
                assert_eq!(ready(writer), Err(StorageError::PayloadLimitExceeded));
                let shard = db.shards[0].state.try_lock().unwrap();
                let old = &shard.entries[&a];
                assert_eq!(old.value, "a");
                assert_eq!(old.expiration.as_ref().unwrap().deadline, 1000);
                drop(shard);
                assert_eq!(db.get(&a).await, None);
                reconcile(&db, 1001, (2, 9, 1)).await;
            }
        }
    })
    .await;
}

fn cancel_at<T>(future: impl Future, lock: &Mutex<T>, grant: bool) {
    let gate = lock.try_lock().unwrap();
    let mut future = Box::pin(future);
    pending(future.as_mut());
    if grant {
        handoff(lock, gate);
    }
    drop(future);
}

#[tokio::test]
async fn cancelled_expiration_waiters_release_guards_without_touching_the_ring() {
    within(async {
        for grant in [false, true] {
            let (db, clock) = timed(64, 2, 10);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 63, 2);
            let keys = [b.clone(), a.clone()];
            for key in &keys {
                db.set(key, b"v").await.unwrap();
                assert_eq!(db.expire(key, 1).await, Ok(true));
            }
            let low = &db.shards[0].state;
            let high = &db.shards[63].state;
            cancel_at(db.expire(&a, 0), low, grant);
            cancel_at(db.ttl(&a), low, grant);
            cancel_at(db.get(&a), low, grant);
            cancel_at(db.dbsize(), high, grant);
            cancel_at(db.del(&keys), high, grant);
            cancel_at(db.exists(&keys), high, grant);
            cancel_at(db.expire(&a, 2), &db.accounting, grant);
            cancel_at(db.expire(&a, 0), &db.accounting, grant);
            cancel_at(db.del(&keys), &db.accounting, grant);
            cancel_at(db.set(&a, b"new"), &db.accounting, grant);
            {
                let mut set = Box::pin(db.set(&a, b"new"));
                let gate = final_wait(&db, 0, set.as_mut());
                if grant {
                    handoff(&db.accounting, gate);
                }
                drop(set);
            }
            assert_eq!(clock.reads(), 2);
            reconcile(&db, 0, (2, 8, 2)).await;
            for key in &keys {
                assert_eq!(db.get(key).await, Some("v".into()));
                assert_eq!(db.ttl(key).await, RemainingMillis(1000));
            }
            // Drop a completed future without using its reply.
            let mut expire = Box::pin(db.expire(&a, 0));
            assert!(poll(expire.as_mut()).is_ready());
            drop(expire);
            assert_eq!(db.del(&keys).await, 1);
            reconcile(&db, 0, (0, 0, 0)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn m6_final_memory_check_and_cancellation_keep_index_recency_and_deadline() {
    within(async {
        for cancel in [false, true] {
            let clock = Arc::new(super::super::expiration::ManualClock::default());
            let db = Store::with_clock_and_memory(
                StorageLimits::default(),
                ShardCount::new(3).unwrap(),
                clock,
                Some(520),
            )
            .unwrap();
            let a = key_on(&db, 0, 0);
            let b = key_on(&db, 2, 1);
            for shard in &db.shards {
                shard.state.lock().await.rebuild_index().unwrap();
            }
            db.set(&a, b"a").await.unwrap();
            db.expire(&a, 1).await.unwrap();
            let before = db.shards[0].state.lock().await.entries[&a].stamp;
            let mut writer = Box::pin(db.set(&a, b"aa"));
            if cancel {
                let guard = final_wait(&db, 0, writer.as_mut());
                drop(writer);
                drop(guard);
            } else {
                // Both initial checks fit. The competing SET queues first
                // and consumes the spare charge before the final check.
                let mut other = pin!(db.set(&b, b"b"));
                let gate = db.accounting.try_lock().unwrap();
                pending(other.as_mut());
                pending(writer.as_mut());
                drop(gate);
                pending(other.as_mut());
                pending(writer.as_mut());
                ready(other).unwrap();
                assert_eq!(
                    ready(writer.as_mut()),
                    Err(StorageError::MemoryLimitExceeded)
                );
            }
            let local = db.shards[0].state.lock().await;
            assert_eq!(local.entries[&a].stamp, before);
            assert_eq!(local.entries[&a].value, "a");
            assert_eq!(
                local.entries[&a].expiration.as_ref().unwrap().deadline,
                1000
            );
            assert!(local.valid_index());
            drop(local);
            reconcile(&db, 0, if cancel { (1, 4, 1) } else { (2, 8, 1) }).await;
        }
    })
    .await;
}
