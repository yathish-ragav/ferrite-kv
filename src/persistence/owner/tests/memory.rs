use super::*;
use crate::persistence::{
    HEADER_BYTES, VersionedEffect, decode_record_versioned, encode_record_versioned,
};

pub(in crate::persistence) fn options(format: Format, eviction: bool) -> ReplayOptions {
    ReplayOptions {
        format,
        limits: StorageLimits::default(),
        shards: ShardCount::new(1).unwrap(),
        policy: if eviction {
            MemoryPolicy::sampled_lru(259).unwrap()
        } else {
            MemoryPolicy::noeviction(Some(259)).unwrap()
        },
    }
}

fn open(tmp: &Temp, mode: OpenMode, durability: Durability, eviction: bool) -> FileOwner {
    FileOwner::open_versioned(&tmp.0, mode, durability, options(Format::V2, eviction))
        .unwrap_or_else(|error| {
            panic!("composite open {mode:?} {durability:?} eviction={eviction}: {error:?}")
        })
}

fn meta(tmp: &Temp) -> Metadata {
    Metadata::decode_versioned(Format::V2, &fs::read(tmp.0.join(files::META)).unwrap()).unwrap()
}

#[test]
fn composite_is_one_record_and_recovers_under_both_policies() {
    for durability in [Always, Everysec, Never] {
        let tmp = Temp::new();
        let mut db = open(&tmp, Initialize, durability, true);
        db.set(b"a", b"x").unwrap();
        let (before, _) = db.status().unwrap();
        db.set(b"b", b"\0\xff").unwrap();
        let (after, installed) = db.status().unwrap();
        assert_eq!(after.sequence, 2);
        assert_eq!(
            installed.synchronized_sequence,
            if durability == Always { 2 } else { 0 }
        );
        assert_eq!(db.get(b"a"), Ok(None));
        assert_eq!(db.get(b"b").unwrap().as_deref(), Some(&b"\0\xff"[..]));
        let log = tmp.log();
        let record =
            decode_record_versioned(Format::V2, &log[before.end_offset as usize..]).unwrap();
        assert_eq!(
            record.effect,
            VersionedEffect::EvictSet {
                victims: vec![b"a"],
                key: b"b",
                value: b"\0\xff"
            }
        );
        assert_eq!(record.header.predecessor_crc, before.checksum);
        assert_eq!(record.checksum, after.checksum);
        db.close().unwrap();
        assert_eq!(
            meta(&tmp).synchronized_sequence,
            if durability == Never { 0 } else { 2 }
        );
        for eviction in [false, true] {
            let mut db = open(&tmp, Reopen, Never, eviction);
            assert_eq!(db.get(b"a"), Ok(None));
            assert_eq!(db.get(b"b").unwrap().as_deref(), Some(&b"\0\xff"[..]));
            assert_eq!(db.store.totals(), (1, 3, 0));
            db.close().unwrap();
        }
    }
}

#[test]
fn scratch_reservation_failure_returns_no_owner_and_preserves_pair() {
    for (format, eviction) in [(Format::V1, false), (Format::V2, false), (Format::V2, true)] {
        let tmp = Temp::new();
        let options = options(format, eviction);
        let mut db = FileOwner::open_versioned(&tmp.0, Initialize, Always, options).unwrap();
        db.set(b"a", b"x").unwrap();
        db.close().unwrap();
        let log = tmp.log();
        let metadata = fs::read(tmp.0.join(files::META)).unwrap();

        EVENTS.with_borrow_mut(Vec::clear);
        FAIL.set(Some(Stage::ScratchReserve));
        assert!(matches!(
            FileOwner::open_versioned(&tmp.0, Reopen, Always, options),
            Err(Error::Codec(CodecError::Allocation))
        ));
        assert!(!EVENTS.with_borrow(|events| events.contains(&Stage::AofSync)));
        assert_eq!(tmp.log(), log);
        assert_eq!(fs::read(tmp.0.join(files::META)).unwrap(), metadata);

        let mut db = FileOwner::open_versioned(&tmp.0, Reopen, Always, options).unwrap();
        assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
        assert_eq!(db.status().unwrap().0.sequence, 1);
        db.close().unwrap();
    }
}

#[test]
fn format_selection_never_modifies_mismatched_pair_or_stale_temp() {
    for (actual, wrong) in [(Format::V1, Format::V2), (Format::V2, Format::V1)] {
        let tmp = Temp::new();
        let mut db =
            FileOwner::open_versioned(&tmp.0, Initialize, Always, options(actual, false)).unwrap();
        db.set(b"a", b"x").unwrap();
        assert_eq!(
            db.set(b"b", b"x"),
            Err(Error::Rejected(Rejection::Storage(
                StorageError::MemoryLimitExceeded
            )))
        );
        db.close().unwrap();
        let stale = tmp.0.join("data.meta.tmp");
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&stale)
            .unwrap()
            .write_all(b"evidence")
            .unwrap();
        let original = tmp.log();
        let metadata = fs::read(tmp.0.join(files::META)).unwrap();
        assert!(FileOwner::open_versioned(&tmp.0, Reopen, Always, options(wrong, false)).is_err());
        let backup = Temp::new();
        assert!(
            RepairReview::inspect_versioned(&tmp.0, &backup.0, options(wrong, false), None)
                .is_err()
        );
        assert_eq!(fs::read_dir(&backup.0).unwrap().count(), 0);
        assert_eq!(tmp.log(), original);
        assert_eq!(fs::read(tmp.0.join(files::META)).unwrap(), metadata);
        assert_eq!(fs::read(&stale).unwrap(), b"evidence");
        FileOwner::open_versioned(&tmp.0, Reopen, Always, options(actual, false))
            .unwrap()
            .close()
            .unwrap();
        assert!(!stale.exists());
    }
    let empty = Temp::new();
    assert!(
        FileOwner::open_versioned(&empty.0, Initialize, Always, options(Format::V1, true)).is_err()
    );
    assert_eq!(fs::read_dir(&empty.0).unwrap().count(), 0);
}

#[test]
fn composite_partial_zero_uncertain_and_failed_barrier_stop_owner() {
    for (actions, complete, partial) in [
        (vec![Action::Short(0)], false, false),
        (vec![Action::Fail(nix::libc::ENOSPC)], false, false),
        (
            vec![Action::Short(37), Action::Fail(nix::libc::EIO)],
            false,
            true,
        ),
        (vec![Action::Lost], true, false),
    ] {
        let tmp = Temp::new();
        let mut db = open(&tmp, Initialize, Always, true);
        db.set(b"a", b"x").unwrap();
        let before = tmp.log();
        WRITES.with_borrow_mut(|w| w.extend(actions));
        assert!(db.set(b"b", b"x").is_err());
        assert_eq!(db.get(b"a"), Err(Error::Stopped));
        assert_eq!(db.set(b"c", b"x"), Err(Error::Stopped));
        drop(db);
        if partial {
            assert!(
                FileOwner::open_versioned(&tmp.0, Reopen, Never, options(Format::V2, true))
                    .is_err()
            );
            assert_eq!(tmp.log().len(), before.len() + 37);
        } else {
            let mut db = open(&tmp, Reopen, Never, true);
            assert_eq!(db.get(b"a").unwrap().is_some(), !complete);
            assert_eq!(db.get(b"b").unwrap().is_some(), complete);
            db.close().unwrap();
        }
    }
    for stage in [
        Stage::Encode,
        Stage::Append,
        Stage::Apply,
        Stage::Applied,
        Stage::AofSync,
        Stage::MetadataWrite,
        Stage::MetadataSync,
        Stage::Replace,
        Stage::DirectorySync,
        Stage::Release,
    ] {
        let tmp = Temp::new();
        let clock = Arc::new(Manual::default());
        clock.set(100);
        let mut db = FileOwner::open_observed_versioned(
            &tmp.0,
            Initialize,
            Always,
            options(Format::V2, true),
            clock.clone(),
            None,
        )
        .unwrap();
        db.set(b"a", b"x").unwrap();
        // No floor advance: metadata faults occur at the AOF barrier.
        FAIL.set(Some(stage));
        assert!(db.set(b"b", b"x").is_err(), "{stage:?}");
        assert_eq!(db.dbsize(), Err(Error::Stopped));
        drop(db);
        let mut db = open(&tmp, Reopen, Always, false);
        let complete = !matches!(stage, Stage::Encode | Stage::Append);
        assert_eq!(db.get(b"a").unwrap().is_some(), !complete, "{stage:?}");
        assert_eq!(db.get(b"b").unwrap().is_some(), complete, "{stage:?}");
        db.close().unwrap();
    }
}

#[test]
fn composite_repair_requires_semantic_witness_and_format_bound_approval() {
    for cut_payload in [false, true] {
        let tmp = Temp::new();
        let mut db = open(&tmp, Initialize, Always, true);
        db.set(b"a", b"x").unwrap();
        let (prefix, metadata) = db.status().unwrap();
        db.close().unwrap();
        let effect = VersionedEffect::EvictSet {
            victims: vec![b"a"],
            key: b"b",
            value: b"x",
        };
        let candidate =
            encode_record_versioned(Format::V2, 2, metadata.floor, prefix.checksum, &effect)
                .unwrap();
        let cut = if cut_payload {
            HEADER_BYTES + 5
        } else {
            candidate.len() - 1
        };
        tmp.append(&candidate[..cut]);
        let before = tmp.log();
        let backup = Temp::new();
        if cut_payload {
            assert!(
                RepairReview::inspect_versioned(&tmp.0, &backup.0, options(Format::V2, true), None)
                    .is_err()
            );
        }
        let witness = cut_payload.then_some(candidate.as_slice());
        let review =
            RepairReview::inspect_versioned(&tmp.0, &backup.0, options(Format::V2, false), witness)
                .unwrap();
        let mut approval = review.evidence();
        assert_eq!(approval.format, Format::V2);
        approval.format = Format::V1;
        assert_eq!(
            review.authorize_truncation(approval),
            Err(Error::RepairRefused)
        );
        assert_eq!(tmp.log(), before);
        let backup = Temp::new();
        let review =
            RepairReview::inspect_versioned(&tmp.0, &backup.0, options(Format::V2, true), witness)
                .unwrap();
        let approval = review.evidence();
        review.authorize_truncation(approval).unwrap();
        assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), before);
        assert_eq!(
            fs::read(backup.0.join("original.meta")).unwrap(),
            metadata.encode_versioned(Format::V2).unwrap()
        );
        let mut db = open(&tmp, Reopen, Never, false);
        assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
        assert_eq!(db.get(b"b"), Ok(None));
        db.close().unwrap();
    }
}

#[test]
fn composite_everysec_deadline_and_never_floor_remain_independent() {
    for durability in [Everysec, Never] {
        let tmp = Temp::new();
        let clock = Arc::new(Manual::default());
        clock.set(100);
        let mut db = FileOwner::open_observed_versioned(
            &tmp.0,
            Initialize,
            durability,
            options(Format::V2, true),
            clock.clone(),
            None,
        )
        .unwrap();
        NOW.set(Some(Instant::now()));
        db.set(b"a", b"x").unwrap();
        let deadline = db.sync_deadline().unwrap();
        assert_eq!(db.expire(b"a", 1), Ok(true));
        clock.set(200);
        db.set(b"b", b"x").unwrap();
        assert_eq!(db.sync_deadline().unwrap(), deadline);
        assert_eq!(meta(&tmp).floor, 200);
        assert_eq!(meta(&tmp).synchronized_sequence, 0);
        if durability == Everysec {
            db.wait_for_sync().unwrap();
            assert_eq!(meta(&tmp).synchronized_sequence, 3);
        }
        NOW.set(None);
        db.close().unwrap();
    }
}

#[test]
fn composite_repair_refuses_missing_victim_and_mismatched_witness() {
    let tmp = Temp::new();
    let mut db = open(&tmp, Initialize, Always, true);
    db.set(b"a", b"x").unwrap();
    let (prefix, metadata) = db.status().unwrap();
    db.close().unwrap();
    let invalid = encode_record_versioned(
        Format::V2,
        2,
        metadata.floor,
        prefix.checksum,
        &VersionedEffect::EvictSet {
            victims: vec![b"z"],
            key: b"b",
            value: b"x",
        },
    )
    .unwrap();
    tmp.append(&invalid[..invalid.len() - 1]);
    let before = tmp.log();
    let backup = Temp::new();
    for witness in [None, Some(invalid.as_slice())] {
        assert!(
            RepairReview::inspect_versioned(&tmp.0, &backup.0, options(Format::V2, true), witness)
                .is_err()
        );
        assert_eq!(fs::read_dir(&backup.0).unwrap().count(), 0);
    }
    let valid = encode_record_versioned(
        Format::V2,
        2,
        metadata.floor,
        prefix.checksum,
        &VersionedEffect::EvictSet {
            victims: vec![b"a"],
            key: b"b",
            value: b"x",
        },
    )
    .unwrap();
    assert!(
        RepairReview::inspect_versioned(&tmp.0, &backup.0, options(Format::V2, true), Some(&valid))
            .is_err()
    );
    assert_eq!(tmp.log(), before);
    assert_eq!(meta(&tmp), metadata);
}

#[test]
fn never_floor_publication_failure_precedes_composite_append() {
    let tmp = Temp::new();
    let clock = Arc::new(Manual::default());
    clock.set(100);
    let mut db = FileOwner::open_observed_versioned(
        &tmp.0,
        Initialize,
        Never,
        options(Format::V2, true),
        clock.clone(),
        None,
    )
    .unwrap();
    db.set(b"a", b"x").unwrap();
    db.expire(b"a", 10).unwrap();
    let prefix = tmp.log();
    clock.set(200);
    FAIL.set(Some(Stage::MetadataSync));
    assert!(db.set(b"b", b"x").is_err());
    assert_eq!(db.get(b"a"), Err(Error::Stopped));
    drop(db);
    assert_eq!(tmp.log(), prefix);
    assert_eq!(meta(&tmp).floor, 100);
    let mut db = FileOwner::open_observed_versioned(
        &tmp.0,
        Reopen,
        Never,
        options(Format::V2, true),
        clock,
        None,
    )
    .unwrap();
    assert_eq!(db.get(b"a").unwrap().as_deref(), Some(&b"x"[..]));
    assert_eq!(db.get(b"b"), Ok(None));
    db.close().unwrap();
}
