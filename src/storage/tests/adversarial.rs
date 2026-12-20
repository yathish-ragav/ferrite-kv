//! Drive real storage futures one poll at a time. No spawned task can
//! advance them between a lock observation and cancellation.

use std::pin::{Pin, pin};
use std::task::Poll;

use tokio::task::coop::unconstrained;

use super::sharding::{configured, key_on};
use super::*;

mod expiration;
mod tcp;

// A cooperative budget yield must not masquerade as mutex contention.
// Only individual, finite polls run outside Tokio's cooperative budget.
fn poll<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    pin!(unconstrained(future)).poll(&mut Context::from_waker(Waker::noop()))
}

fn pending(future: Pin<&mut impl Future>) {
    assert!(poll(future).is_pending(), "operation finished too early");
}

fn ready<F: Future>(future: Pin<&mut F>) -> F::Output {
    let Poll::Ready(result) = poll(future) else {
        panic!("expected immediate progress");
    };
    result
}

// With no independently running clients, a released but unavailable mutex
// witnesses a queued waiter. Do not poll the recipient during this check.
fn handoff<T>(lock: &Mutex<T>, guard: MutexGuard<'_, T>) {
    drop(guard);
    assert!(lock.try_lock().is_err(), "missing queued acquisition");
}

async fn cancel_partial(delete: bool) {
    for grant_first in [false, true] {
        let db = configured(64, 2, 8);
        let low = key_on(&db, 0, 1);
        let high = key_on(&db, 63, 2);
        let keys = [high.clone(), low.clone(), high.clone(), low.clone()];
        db.set(&low, b"a").await.unwrap();
        db.set(&high, b"b").await.unwrap();

        {
            let last = &db.shards[63].state;
            let guard = last.try_lock().unwrap();
            let mut batch = Box::pin(async {
                if delete {
                    db.del(&keys).await
                } else {
                    db.exists(&keys).await
                }
            });
            pending(batch.as_mut());
            assert!(db.shards[0].state.try_lock().is_err());
            assert_eq!(ready(pin!(db.dbsize())), 2);
            if grant_first {
                handoff(last, guard);
            }
            drop(batch);
            // Also exercise progress while the later shard is still blocked.
            assert_eq!(ready(pin!(db.get(&low))), Some("a".into()));
        }

        assert_eq!(db.get(&high).await, Some("b".into()));
        check_usage(&db, 2, 8).await;
        assert_eq!(db.exists(&keys).await, 4);
        assert_eq!(db.del(&keys).await, 2);
        check_usage(&db, 0, 0).await;
    }
}

#[tokio::test]
async fn cancel_del_after_first_shard() {
    within(cancel_partial(true)).await;
}

#[tokio::test]
async fn cancel_exists_after_first_shard() {
    within(cancel_partial(false)).await;
}

// Queue a probe behind SET's first accounting request. After the first
// handoff the probe must still wait. Only SET can release accounting to it.
// SET retains the shard and runs prepare_set synchronously before requeuing.
pub(super) fn final_wait<'a>(
    db: &'a Store,
    index: usize,
    mut writer: Pin<&mut impl Future>,
) -> MutexGuard<'a, Accounting> {
    let initial = db.accounting.try_lock().unwrap();
    pending(writer.as_mut());
    assert!(db.shards[index].state.try_lock().is_err());
    let mut probe = pin!(db.accounting.lock());
    pending(probe.as_mut());
    drop(initial);
    pending(probe.as_mut());
    pending(writer);
    let guard = ready(probe.as_mut());
    assert!(db.shards[index].state.try_lock().is_err());
    guard
}

async fn cancel_set(final_check: bool) {
    for overwrite in [false, true] {
        for grant_first in [false, true] {
            let db = configured(3, 2, 12);
            let key = key_on(&db, 0, 1);
            let other = key_on(&db, 2, 2);
            db.set(&other, b"b").await.unwrap();
            if overwrite {
                db.set(&key, b"a").await.unwrap();
            }
            let before = if overwrite { (2, 8) } else { (1, 4) };
            let shard = &db.shards[0].state;
            if !overwrite {
                assert_eq!(shard.try_lock().unwrap().entries.capacity(), 0);
            }

            {
                let mut writer = Box::pin(db.set(&key, b"grown"));
                let guard = if final_check {
                    final_wait(&db, 0, writer.as_mut())
                } else {
                    let guard = db.accounting.try_lock().unwrap();
                    pending(writer.as_mut());
                    assert!(shard.try_lock().is_err());
                    guard
                };
                assert_eq!((guard.entries, guard.payload_bytes), before);
                if grant_first {
                    handoff(&db.accounting, guard);
                }
                drop(writer);
                let state = shard.try_lock().expect("cancelled SET retained shard");
                if !overwrite {
                    // Map growth is visible even after dropping a prepared insert.
                    assert_eq!(state.entries.capacity() > 0, final_check);
                }
            }

            assert_eq!(db.get(&key).await, overwrite.then(|| "a".into()));
            assert_eq!(db.get(&other).await, Some("b".into()));
            check_usage(&db, before.0, before.1).await;
            db.set(&key, b"grown").await.unwrap();
            assert_eq!(db.get(&key).await, Some("grown".into()));
            check_usage(&db, 2, 12).await;
        }
    }
}

#[tokio::test]
async fn cancel_insert_and_overwrite_at_initial_accounting() {
    within(cancel_set(false)).await;
}

#[tokio::test]
async fn cancel_insert_and_overwrite_at_final_accounting() {
    within(cancel_set(true)).await;
}

#[tokio::test]
async fn cancel_del_with_all_shards_waiting_for_accounting() {
    within(async {
        for grant_first in [false, true] {
            let db = configured(3, 3, 12);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 1, 2);
            let c = key_on(&db, 2, 3);
            let keys = [c.clone(), b.clone(), a.clone(), b.clone(), c.clone()];
            for key in [&a, &b, &c] {
                db.set(key, b"v").await.unwrap();
            }
            {
                let guard = db.accounting.try_lock().unwrap();
                let mut deletion = Box::pin(db.del(&keys));
                pending(deletion.as_mut());
                assert!(db.shards.iter().all(|s| s.state.try_lock().is_err()));
                assert_eq!((guard.entries, guard.payload_bytes), (3, 12));
                if grant_first {
                    handoff(&db.accounting, guard);
                }
                drop(deletion);
                assert!(db.shards.iter().all(|s| s.state.try_lock().is_ok()));
            }
            for key in [&a, &b, &c] {
                assert_eq!(db.get(key).await, Some("v".into()));
            }
            assert_eq!(db.exists(&keys).await, 5);
            check_usage(&db, 3, 12).await;
            assert_eq!(db.del(&keys).await, 3);
            assert_eq!(db.del(&keys).await, 0);
            check_usage(&db, 0, 0).await;
            db.set(&a, b"v").await.unwrap();
            check_usage(&db, 1, 4).await;
        }
    })
    .await;
}

// FIFO order starting under the test guard:
// B(initial), A(initial), probe -> probe, B(final), A(final).
// B's commit must be visible while A is still waiting for its second turn.
pub(super) fn commit_between_checks(
    db: &Store,
    a: &Bytes,
    value: &[u8],
    b: &Bytes,
) -> Result<(), StorageError> {
    commit_between_checks_with(db, a, value, b, || {})
}

pub(super) fn commit_between_checks_with(
    db: &Store,
    a: &Bytes,
    value: &[u8],
    b: &Bytes,
    before_second_prepare: impl FnOnce(),
) -> Result<(), StorageError> {
    let guard = db.accounting.try_lock().unwrap();
    let before = (guard.entries, guard.payload_bytes);
    let mut first = pin!(db.set(b, b"b"));
    let mut second = pin!(db.set(a, value));
    let mut probe = pin!(db.accounting.lock());

    pending(first.as_mut());
    pending(second.as_mut());
    pending(probe.as_mut());
    assert!(db.shards[db.shard_index(a)].state.try_lock().is_err());
    assert!(db.shards[db.shard_index(b)].state.try_lock().is_err());
    drop(guard);

    pending(first.as_mut());
    pending(probe.as_mut()); // A still precedes the probe.
    before_second_prepare();
    pending(second.as_mut());
    let unchanged = ready(probe.as_mut());
    assert_eq!((unchanged.entries, unchanged.payload_bytes), before);
    handoff(&db.accounting, unchanged);

    ready(first.as_mut()).unwrap();
    assert!(db.accounting.try_lock().is_err(), "A did not queue again");
    assert!(db.shards[db.shard_index(a)].state.try_lock().is_err());
    assert_eq!(ready(pin!(db.get(b))), Some("b".into()));
    ready(second.as_mut())
}

#[tokio::test]
async fn final_admission_rechecks_last_entry_bytes_and_precedence() {
    within(async {
        for (entries, bytes, rejection) in [
            (1, 8, StorageError::EntryLimitExceeded),
            (2, 4, StorageError::PayloadLimitExceeded),
            (1, 4, StorageError::EntryLimitExceeded),
        ] {
            let db = configured(64, entries, bytes);
            let a = key_on(&db, 0, 1);
            let b = key_on(&db, 63, 2);
            assert_eq!(commit_between_checks(&db, &a, b"a", &b), Err(rejection));
            assert!(db.shards[0].state.try_lock().unwrap().entries.capacity() > 0);
            assert_eq!(db.get(&a).await, None);
            assert_eq!(db.get(&b).await, Some("b".into()));
            check_usage(&db, 1, 4).await;
        }
    })
    .await;
}

#[tokio::test]
async fn final_admission_rejects_growth_after_competing_insert() {
    within(async {
        let db = configured(3, 2, 8);
        let a = key_on(&db, 2, 1);
        let b = key_on(&db, 0, 2);
        db.set(&a, b"a").await.unwrap();
        assert_eq!(
            commit_between_checks(&db, &a, b"grown", &b),
            Err(StorageError::PayloadLimitExceeded)
        );
        assert_eq!(db.get(&a).await, Some("a".into()));
        assert_eq!(db.get(&b).await, Some("b".into()));
        check_usage(&db, 2, 8).await;
    })
    .await;
}

#[tokio::test]
async fn final_admission_accounts_for_intervening_shrink() {
    within(async {
        let db = configured(16, 2, 12);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 15, 2);
        db.set(&b, b"large").await.unwrap();
        check_usage(&db, 1, 8).await;
        commit_between_checks(&db, &a, b"a", &b).unwrap();
        assert_eq!(db.get(&a).await, Some("a".into()));
        assert_eq!(db.get(&b).await, Some("b".into()));
        check_usage(&db, 2, 8).await;
        // Spend exactly the four bytes released by B.
        db.set(&a, b"grown").await.unwrap();
        check_usage(&db, 2, 12).await;
    })
    .await;
}

#[tokio::test]
async fn final_admission_accounts_for_intervening_delete() {
    within(async {
        let db = configured(3, 2, 10);
        let a = key_on(&db, 0, 1);
        let b = key_on(&db, 2, 2);
        db.set(&b, b"old").await.unwrap();
        let keys = [b.clone(), b.clone()];
        let mut writer = pin!(db.set(&a, b"a"));
        let mut deletion = pin!(db.del(&keys));

        // DEL takes the probe's place between the two SET requests.
        let guard = db.accounting.try_lock().unwrap();
        pending(writer.as_mut());
        pending(deletion.as_mut());
        assert!(db.shards[0].state.try_lock().is_err());
        assert!(db.shards[2].state.try_lock().is_err());
        drop(guard);
        pending(deletion.as_mut());
        pending(writer.as_mut());
        assert_eq!(ready(deletion.as_mut()), 1);
        assert!(db.accounting.try_lock().is_err());
        assert!(db.shards[0].state.try_lock().is_err());
        assert_eq!(ready(pin!(db.get(&b))), None);
        ready(writer.as_mut()).unwrap();

        assert_eq!(db.get(&a).await, Some("a".into()));
        check_usage(&db, 1, 4).await;
        db.set(&b, b"new").await.unwrap();
        check_usage(&db, 2, 10).await;
    })
    .await;
}

#[tokio::test]
async fn intersecting_batches_queue_readers_deletes_and_reinsertion() {
    within(async {
        let db = configured(64, 4, 16);
        let a = key_on(&db, 0, 1);
        let x = key_on(&db, 0, 2);
        let b = key_on(&db, 1, 3);
        let c = key_on(&db, 63, 4);
        for key in [&a, &x, &b, &c] {
            db.set(key, b"v").await.unwrap();
        }

        let left = [b.clone(), x.clone(), a.clone(), b.clone()];
        let right = [b.clone(), c.clone(), c.clone()];
        let reversed = [c.clone(), b.clone(), c.clone()];
        let all = [c.clone(), b.clone(), a.clone(), x.clone(), b.clone()];
        assert_eq!(db.exists(&all).await, 5);
        let gate = db.shards[1].state.try_lock().unwrap();
        let mut first = pin!(db.del(&left));
        let mut middle = pin!(db.exists(&reversed));
        let mut second = pin!(db.del(&right));
        let mut insert = pin!(db.set(&b, b"new"));
        let mut last = pin!(db.exists(&all));

        pending(first.as_mut());
        assert!(db.shards[0].state.try_lock().is_err());
        pending(middle.as_mut());
        pending(second.as_mut());
        pending(insert.as_mut());
        pending(last.as_mut()); // waits on shard 0, behind the first deletion
        assert!(db.shards[63].state.try_lock().is_ok());
        assert_eq!(ready(pin!(db.dbsize())), 4);
        handoff(&db.shards[1].state, gate);

        assert_eq!(ready(first.as_mut()), 3);
        assert_eq!(ready(middle.as_mut()), 2); // only c, twice
        assert_eq!(ready(second.as_mut()), 1);
        assert_eq!(ready(pin!(db.dbsize())), 0);
        ready(insert.as_mut()).unwrap();
        assert_eq!(ready(last.as_mut()), 2); // only b, twice
        assert_eq!(db.get(&b).await, Some("new".into()));
        check_usage(&db, 1, 6).await;
    })
    .await;
}

#[tokio::test]
async fn reconcile_binary_workloads_at_both_ceilings() {
    within(async {
        for count in [1, 3, 16, 64] {
            let db = configured(count, 3, 12);
            let empty = Bytes::new();
            let a = key_on(&db, 0, 0xff);
            let b = key_on(&db, count - 1, 0);
            let c = key_on(&db, 0, 1);
            let left = [empty.clone(), a.clone(), empty.clone()];
            let right = [b.clone(), a.clone(), b.clone()];
            for round in 0..8 {
                db.set(&empty, b"").await.unwrap();
                db.set(&a, b"\xff\0\r\n").await.unwrap();
                assert_eq!(
                    db.set(&b, b"abc").await,
                    Err(StorageError::PayloadLimitExceeded)
                );
                assert_eq!(db.get(&b).await, None);
                check_usage(&db, 2, 7).await;

                db.set(&b, b"\0\xff").await.unwrap();
                assert_eq!(db.set(&c, b"").await, Err(StorageError::EntryLimitExceeded));
                assert_eq!(
                    db.set(&a, b"grown").await,
                    Err(StorageError::PayloadLimitExceeded)
                );
                assert_eq!(db.get(&a).await.unwrap().as_ref(), b"\xff\0\r\n");
                assert_eq!(db.get(&empty).await, Some(Bytes::new()));
                assert_eq!(db.get(&c).await, None);
                check_usage(&db, 3, 12).await;

                db.set(&a, b"").await.unwrap();
                assert_eq!(db.get(&a).await, Some(Bytes::new()));
                check_usage(&db, 3, 8).await;
                db.set(&b, b"\0\xffgrow").await.unwrap();
                assert_eq!(db.get(&b).await.unwrap().as_ref(), b"\0\xffgrow");
                check_usage(&db, 3, 12).await;

                // Both batches require shard 0 first, even on the one-shard control.
                let (first, second) = if round % 2 == 0 {
                    (&left, &right)
                } else {
                    (&right, &left)
                };
                let gate = db.shards[0].state.try_lock().unwrap();
                let mut one = pin!(db.del(first));
                let mut two = pin!(db.del(second));
                pending(one.as_mut());
                pending(two.as_mut());
                handoff(&db.shards[0].state, gate);
                assert_eq!(ready(one.as_mut()), 2);
                assert!(db.shards[0].state.try_lock().is_err());
                assert_eq!(ready(pin!(db.dbsize())), 1);
                // The survivor is either the grown pair or the empty pair.
                let remaining = if round % 2 == 0 { 9 } else { 0 };
                assert_eq!(db.accounting.try_lock().unwrap().payload_bytes, remaining);
                assert_eq!(ready(two.as_mut()), 1);
                check_usage(&db, 0, 0).await;
            }
        }
    })
    .await;
}
