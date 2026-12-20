use super::*;
use crate::storage::{Accounting, Stamp};

#[test]
fn m6_private_ceiling_recovery_and_fallible_index_build() {
    for count in [1, 3, 16, 64] {
        let clock = Arc::new(Manual::default());
        let mut db = Exclusive::with_memory_limit(
            StorageLimits::default(),
            ShardCount::new(count).unwrap(),
            clock.clone(),
            Some(516),
        )
        .unwrap();
        db.replay_record(
            0,
            &Effect::Set {
                key: b"a",
                value: b"v",
            },
        )
        .unwrap();
        db.replay_record(
            0,
            &Effect::PexpireAt {
                key: b"a",
                deadline: 1000,
            },
        )
        .unwrap();
        db.replay_record(
            0,
            &Effect::Set {
                key: b"b",
                value: b"v",
            },
        )
        .unwrap();
        assert_eq!(db.totals(), (2, 4, 1));
        assert!(matches!(
            db.prepare_set(b"a", b"vv"),
            Err(PrepareError::Storage(StorageError::MemoryLimitExceeded))
        ));
        assert_eq!(
            snapshot(&mut db)[b"a".as_slice()],
            (b"v".to_vec(), Some(1000))
        );
        assert!(
            db.store
                .shards
                .iter_mut()
                .all(|s| s.state.get_mut().index.is_none())
        );
        // At historical pressure, reclaim only a strictly expired resident.
        db.replay_record(
            1001,
            &Effect::Set {
                key: b"c",
                value: b"v",
            },
        )
        .unwrap();
        clock.set(1001);
        db.finish_replay_with_index(1001, true).unwrap();
        assert_eq!(db.totals(), (2, 4, 0));
        assert_eq!(
            snapshot(&mut db).keys().cloned().collect::<Vec<_>>(),
            [b"b".to_vec(), b"c".to_vec()]
        );
        for shard in &mut db.store.shards {
            let state = shard.state.get_mut();
            assert_eq!(state.index.as_ref().unwrap().clock, Stamp::default());
            assert!(
                state
                    .entries
                    .values()
                    .all(|entry| entry.stamp == Stamp::default())
            );
        }
        let index = db.store.shard_index(b"b");
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        assert_eq!(db.get(b"b"), Some("v".into()));
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        assert_eq!(
            db.store.shards[index].state.get_mut().entries[b"b".as_slice()]
                .stamp
                .tick,
            1
        );
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let _ = index;
        db.prepare_del(&[b"b", b"b"], None).unwrap().apply();
        assert_eq!(db.totals(), (1, 2, 0));
        snapshot(&mut db);
    }

    let (mut db, _) = owner(1, 4, 100);
    db.prepare_set(b"k", b"v").unwrap().apply();
    FAIL.set(Some("rebuild_index"));
    assert_eq!(
        db.finish_replay_with_index(0, true),
        Err(PrepareError::Storage(StorageError::ReservationFailed))
    );
    let state = db.store.shards[0].state.get_mut();
    assert!(state.index.is_none());
    assert!(state.valid_index());
    assert_eq!(
        state.usage(),
        Accounting {
            entries: 1,
            payload_bytes: 2,
            volatile: 0
        }
    );
}

#[test]
fn m6_index_preparation_failures_and_swap_remove_repair() {
    let (mut db, _) = owner(1, 10, 100);
    db.finish_replay_with_index(0, true).unwrap();
    for key in [b"".as_slice(), b"\xff", b"middle", b"last"] {
        db.prepare_set(key, b"v").unwrap().apply();
    }
    db.prepare_expire(b"\xff", 1).unwrap().apply();
    let original = snapshot(&mut db);
    for stage in ["bucket", "index", "key", "index_handle", "value"] {
        FAIL.set(Some(stage));
        assert!(matches!(
            db.prepare_set(b"new", b"new"),
            Err(PrepareError::Storage(StorageError::ReservationFailed))
        ));
        assert_eq!(snapshot(&mut db), original);
    }
    let state = db.store.shards[0].state.get_mut();
    let clock = state.index.as_ref().unwrap().clock;
    let slots = state.index.as_ref().unwrap().keys.clone();
    drop(db.prepare_set(b"\xff", b"replacement").unwrap());
    let state = db.store.shards[0].state.get_mut();
    assert_eq!(state.index.as_ref().unwrap().clock, clock);
    assert_eq!(state.index.as_ref().unwrap().keys, slots);
    db.prepare_set(b"middle", b"updated").unwrap().apply();
    assert_eq!(
        db.store.shards[0].state.get_mut().entries[b"middle".as_slice()].slot,
        Some(2)
    );
    db.prepare_del(&[b"\xff"], None).unwrap().apply();
    assert_eq!(
        db.store.shards[0].state.get_mut().entries[b"last".as_slice()].slot,
        Some(1)
    );
    snapshot(&mut db);
    db.prepare_expire(b"middle", 0).unwrap().apply();
    snapshot(&mut db);
    db.prepare_del(&[b"", b"last"], None).unwrap().apply();
    assert_eq!(db.totals(), (0, 0, 0));
    snapshot(&mut db);
}
