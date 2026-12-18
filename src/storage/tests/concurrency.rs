mod checker;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::sharding::key_on;
use super::{check_usage, within};
use crate::storage::{ShardCount, StorageError, StorageLimits, Store};
use checker::{Entries, MAX_OPS, Op, Op::*, Record, Reply};

async fn observe(db: &Store, clock: &AtomicUsize, op: Op) -> Record {
    // The unique invocation event identifies the call. These events bracket
    // the API call, without observing its internal linearization point.
    let start = clock.fetch_add(1, Ordering::SeqCst);
    let reply = match &op {
        Set(key, value) => Reply::Write(db.set(key, value).await),
        Get(key) => Reply::Value(db.get(key).await),
        Del(keys) => Reply::Count(db.del(keys).await),
        Exists(keys) => Reply::Count(db.exists(keys).await),
        DbSize => Reply::Count(db.dbsize().await),
    };
    let end = clock.fetch_add(1, Ordering::SeqCst);
    assert_ne!(
        reply,
        Reply::Write(Err(StorageError::ReservationFailed)),
        "unexpected allocation failure in small history"
    );
    Record {
        start,
        end,
        op,
        reply,
    }
}

async fn run(limits: StorageLimits, initial: Entries, clients: impl Fn() -> Vec<Vec<Op>>) {
    for count in [1, 16, 64] {
        let shards = ShardCount::new(count).unwrap();
        let db = Store::with_shard_count(limits, shards).unwrap();
        run_once(limits, initial.clone(), clients(), db).await;
    }
}

// Accept the actual store so a history can select keys using its routing seed.
async fn run_once(limits: StorageLimits, initial: Entries, clients: Vec<Vec<Op>>, db: Store) {
    let count: usize = clients.iter().map(Vec::len).sum();
    assert!((1..=MAX_OPS).contains(&count) && clients.iter().all(|ops| !ops.is_empty()));
    assert_eq!(db.limits, limits);
    let shards = db.shards.len();
    let db = Arc::new(db);
    for (key, value) in &initial {
        db.set(key, value).await.unwrap();
    }
    for (key, value) in &initial {
        assert_eq!(db.get(key).await.as_ref(), Some(value));
    }
    check_usage(&db, initial.len(), checker::payload(&initial)).await;

    let clock = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(Barrier::new(clients.len()));
    let mut tasks = JoinSet::new();
    for ops in clients {
        let (db, clock, ready) = (db.clone(), clock.clone(), ready.clone());
        tasks.spawn(async move {
            let mut records = Vec::with_capacity(ops.len());
            ready.wait().await;
            // Only one outstanding operation per client, including reads.
            for op in ops {
                records.push(observe(&db, &clock, op).await);
            }
            records
        });
    }
    let mut history = Vec::with_capacity(count);
    let collected = timeout(Duration::from_secs(3), async {
        while let Some(result) = tasks.join_next().await {
            history.extend(result?);
        }
        Ok::<_, tokio::task::JoinError>(())
    })
    .await;
    if !matches!(collected, Ok(Ok(()))) {
        timeout(Duration::from_secs(1), tasks.shutdown())
            .await
            .expect("history cleanup timed out");
        panic!("history clients failed or timed out: {collected:?}");
    }
    assert_eq!(history.len(), count);
    history.sort_by_key(|record| record.start);

    // Only SET can introduce a key. Public GETs over that domain and the
    // exact quiescent size also detect an unexpected entry outside it.
    let mut observed = Entries::new();
    let written = history.iter().filter_map(|record| match record.op {
        Set(key, _) => Some(Bytes::from_static(key)),
        _ => None,
    });
    for key in initial.keys().cloned().chain(written) {
        if let Some(value) = db.get(&key).await {
            observed.insert(key, value);
        }
    }
    check_usage(&db, observed.len(), checker::payload(&observed)).await;
    assert!(
        checker::admits(limits, &initial, &history, &observed),
        "no legal ordering for {shards:?}, {limits:?}, {initial:?}, {history:?}, {observed:?}"
    );
}

fn limits(max_entries: usize, max_payload_bytes: usize) -> StorageLimits {
    StorageLimits {
        max_entries,
        max_payload_bytes,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routed_intersections_with_collocated_keys_and_competing_set() {
    let limits = limits(4, 16);
    for count in [3, 16, 64] {
        let db = Store::with_shard_count(limits, ShardCount::new(count).unwrap()).unwrap();
        let hot = b"\0\xff";
        let home = db.shard_index(hot);
        let shared = Bytes::from_static(hot);
        let neighbor = key_on(&db, home, 1);
        let left = key_on(&db, (home + 1) % count, 2);
        let right = key_on(&db, (home + 2) % count, 3);
        let initial = Entries::from([
            (shared.clone(), "s".into()),
            (neighbor.clone(), "n".into()),
            (left.clone(), "l".into()),
            (right.clone(), "r".into()),
        ]);
        // Multiplicities 1, 2, 4, 8 distinguish every possible subset.
        let mut snapshot = vec![shared.clone()];
        snapshot.extend(std::iter::repeat_n(neighbor.clone(), 2));
        snapshot.extend(std::iter::repeat_n(left.clone(), 4));
        snapshot.extend(std::iter::repeat_n(right.clone(), 8));
        let reverse = snapshot.iter().rev().cloned().collect();
        let clients = vec![
            vec![Del(vec![left, neighbor, shared.clone(), shared.clone()])],
            vec![Del(vec![shared, right.clone(), right])],
            vec![Set(hot, b"\xff\0"), Get(hot)],
            vec![Exists(snapshot), DbSize, Exists(reverse)],
        ];
        within(run_once(limits, initial, clients, db)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflicting_binary_writes_and_snapshots() {
    let key = b"K\0\xff";
    let other = Bytes::from_static(b"k\0\xff");
    within(run(
        limits(2, 16),
        Entries::from([(other, Bytes::new())]),
        || {
            vec![
                vec![Set(key, b"\xff\0"), Get(key)],
                vec![Set(key, b"\0long\r\n\xfe"), Get(key)],
                vec![Get(key), Get(b"k\0\xff"), DbSize],
            ]
        },
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshots_survive_replacement_and_delete_of_empty_key() {
    // Retain each actual GET handle in the history until after deletion.
    within(run(
        limits(1, 2),
        Entries::from([(Bytes::new(), Bytes::new())]),
        || {
            vec![
                vec![
                    Get(b""),
                    Set(b"", b"\xff\0"),
                    Get(b""),
                    Del(vec![Bytes::new(), Bytes::new()]),
                    Get(b""),
                ],
                vec![Get(b""), Get(b"")],
            ]
        },
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn intersecting_deletes_and_duplicate_exists_are_atomic() {
    let initial = Entries::from([
        ("a".into(), "1".into()),
        ("b".into(), "2".into()),
        ("c".into(), "3".into()),
    ]);
    // Multiplicities 2, 1, 4 distinguish every subset. Only the full
    // set, a alone, c alone and the empty set can actually occur.
    let snapshot = || {
        Exists(vec![
            "a".into(),
            "a".into(),
            "b".into(),
            "c".into(),
            "c".into(),
            "c".into(),
            "c".into(),
        ])
    };
    within(run(limits(3, 6), initial, || {
        vec![
            vec![Del(vec!["a".into(), "b".into(), "b".into()])],
            vec![Del(vec!["c".into(), "b".into()])],
            vec![snapshot(), DbSize, snapshot()],
            vec![Get(b"b")],
        ]
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_delete_releases_capacity_for_exactly_one_insert() {
    for limits in [limits(2, 10), limits(3, 5)] {
        let initial = Entries::from([("a".into(), "1".into()), ("b".into(), "22".into())]);
        within(run(limits, initial, || {
            vec![
                vec![Del(vec!["a".into(), "a".into()]), Set(b"c", b"3")],
                vec![Set(b"d", b"4"), DbSize],
                vec![Set(b"b", b"\0\xff")],
                vec![DbSize, Exists(vec!["a".into(), "c".into(), "d".into()])],
            ]
        }))
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shrinking_growing_and_rejected_overwrites_share_a_full_budget() {
    let initial = Entries::from([
        ("a".into(), "1234".into()),
        ("b".into(), Bytes::new()),
        ("x".into(), "old".into()),
    ]);
    within(run(limits(4, 10), initial, || {
        vec![
            vec![Set(b"a", b""), Set(b"b", b"\0\xff")],
            vec![Set(b"b", b"1234"), Get(b"b")],
            vec![Set(b"x", b"0123456789"), Get(b"x")],
            vec![Set(b"", b"")],
        ]
    }))
    .await;
}
