use super::*;

fn review<'a>(tmp: &Temp, backup: &Temp, witness: Option<&'a [u8]>) -> Result<RepairReview<'a>> {
    RepairReview::inspect(
        &tmp.0,
        &backup.0,
        StorageLimits::default(),
        ShardCount::default(),
        witness,
    )
}

fn fixture(effect: Effect<'_>) -> (Temp, Vec<u8>) {
    let tmp = Temp::new();
    let mut db = tmp.open(Initialize, Always).unwrap();
    db.set(b"k", b"v").unwrap();
    let (prefix, meta) = db.status().unwrap();
    db.close().unwrap();
    let record = encode_record(prefix.sequence + 1, meta.floor, prefix.checksum, &effect).unwrap();
    (tmp, record)
}

#[test]
fn explicit_repair_preserves_exact_pair_rechecks_and_reopens_twice() {
    for cut in [1, 20, 32, 40, 52] {
        let (tmp, record) = fixture(Effect::Del(vec![b"k"]));
        let backup = Temp::new();
        let original = tmp.log();
        tmp.append(&record[..cut]);
        let damaged = tmp.log();
        let metadata = tmp.metadata();
        assert!(tmp.open(Reopen, Never).is_err());
        assert_eq!(tmp.log(), damaged);
        let witness = if cut < record.len() - 4 {
            assert!(review(&tmp, &backup, None).is_err());
            Some(record.as_slice())
        } else {
            None
        };
        let pending = review(&tmp, &backup, witness).unwrap();
        let evidence = pending.evidence();
        assert_eq!(evidence.tail_bytes, cut as u64);
        assert_eq!(evidence.database_id, metadata.database_id);
        assert_eq!(evidence.prefix.end_offset, original.len() as u64);
        assert!(matches!(tmp.open(Reopen, Never), Err(Error::Busy)));
        assert_eq!(tmp.log(), damaged);
        pending.authorize_truncation(evidence).unwrap();
        assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), damaged);
        assert_eq!(
            fs::read(backup.0.join("original.meta")).unwrap(),
            metadata.encode().unwrap()
        );
        assert_eq!(tmp.log(), original);
        for _ in 0..2 {
            let mut db = tmp.open(Reopen, Never).unwrap();
            assert_eq!(db.get(b"k").unwrap().unwrap(), b"v".as_slice());
            assert_eq!(db.status().unwrap().0, evidence.prefix);
            db.close().unwrap();
        }
        let mut db = tmp.open(Reopen, Always).unwrap();
        db.set(b"new", b"after").unwrap();
        assert_eq!(tmp.metadata().synchronized_sequence, 2);
        db.close().unwrap();
    }
}

#[test]
fn wrong_approval_changed_bytes_or_missing_preservation_refuse_truncation() {
    for change in 0..5 {
        let (tmp, record) = fixture(Effect::Del(vec![b"k"]));
        tmp.append(&record[..record.len() - 1]);
        let backup = Temp::new();
        let pending = review(&tmp, &backup, None).unwrap();
        let mut evidence = pending.evidence();
        match change {
            0 => evidence.database_id[0] ^= 1,
            1 => evidence.prefix.end_offset += 1,
            2 => evidence.tail_crc ^= 1,
            3 => fs::remove_file(backup.0.join("original.aof")).unwrap(),
            _ => tmp.append(b"x"),
        }
        let before = tmp.log();
        assert!(pending.authorize_truncation(evidence).is_err());
        assert_eq!(tmp.log(), before);
    }
}

#[test]
fn structural_validity_alone_never_qualifies_for_repair() {
    for effect in [
        Effect::Del(vec![b"k", b"missing"]),
        Effect::PexpireAt {
            key: b"absent",
            deadline: 1000,
        },
    ] {
        let tmp = Temp::new();
        let backup = Temp::new();
        let clock = Arc::new(Manual::default());
        let mut db = tmp.timed(Initialize, Always, &clock).unwrap();
        db.set(b"k", b"v").unwrap();
        let prefix = db.status().unwrap().0;
        db.close().unwrap();
        let record = encode_record(2, 0, prefix.checksum, &effect).unwrap();
        tmp.append(&record[..record.len() - 6]);
        assert!(review(&tmp, &backup, Some(&record)).is_err());
        tmp.append(&record[record.len() - 6..record.len() - 1]);
        let before = tmp.log();
        assert!(matches!(
            review(&tmp, &backup, None),
            Err(Error::RepairRefused)
        ));
        assert_eq!(tmp.log(), before);
        // Even a plausible following tail cannot excuse an invalid prefix.
        tmp.append(&record[record.len() - 1..]);
        tmp.append(b"F");
        assert!(matches!(
            review(&tmp, &backup, None),
            Err(Error::Replay(ReplayError {
                kind: ReplayFailure::InvalidHistory,
                ..
            }))
        ));
    }
    let (tmp, record) = fixture(Effect::Set {
        key: b"other",
        value: b"abc",
    });
    let backup = Temp::new();
    tmp.append(&record[..record.len() - 2]);
    assert!(
        RepairReview::inspect(
            &tmp.0,
            &backup.0,
            StorageLimits {
                max_entries: 1,
                max_payload_bytes: 10
            },
            ShardCount::default(),
            None
        )
        .is_err()
    );
    tmp.append(&record[record.len() - 2..]);
    assert!(review(&tmp, &backup, None).is_err());
    let mut bytes = tmp.log();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(tmp.0.join(files::AOF), &bytes).unwrap();
    assert!(review(&tmp, &backup, None).is_err());
    assert_eq!(tmp.log(), bytes);
}

#[test]
fn repair_rejects_expired_target_wrong_witness_and_synchronized_shortfall() {
    let tmp = Temp::new();
    let clock = Arc::new(Manual::default());
    let mut db = tmp.timed(Initialize, Always, &clock).unwrap();
    db.set(b"k", b"v").unwrap();
    db.expire(b"k", 1).unwrap();
    clock.set(1001);
    assert_eq!(db.ttl(b"k"), Ok(Ttl::Missing));
    let prefix = db.status().unwrap().0;
    db.close().unwrap();
    let candidate = encode_record(3, 1001, prefix.checksum, &Effect::Del(vec![b"k"])).unwrap();
    let wrong = encode_record(3, 1000, prefix.checksum, &Effect::Del(vec![b"k"])).unwrap();
    tmp.append(&candidate[..35]);
    let backup = Temp::new();
    assert!(review(&tmp, &backup, Some(&wrong)).is_err());
    assert!(review(&tmp, &backup, Some(&candidate)).is_err());
    let truncated = &tmp.log()[..prefix.end_offset as usize - 1];
    fs::write(tmp.0.join(files::AOF), truncated).unwrap();
    assert!(review(&tmp, &backup, None).is_err());
    assert_eq!(tmp.log(), truncated);
}

#[test]
fn repair_faults_preserve_original_and_never_return_a_live_handle() {
    use Stage::*;
    for stage in [
        Preserve,
        BackupDataSync,
        BackupMetadataSync,
        BackupDirectorySync,
        Preserved,
        Truncate,
        Truncated,
        RepairSync,
        Replay,
        AofSync,
        MetadataWrite,
        MetadataSync,
        Replace,
        DirectorySync,
        Close,
    ] {
        let (tmp, record) = fixture(Effect::Del(vec![b"k"]));
        let original = tmp.log();
        tmp.append(&record[..record.len() - 1]);
        let damaged = tmp.log();
        let backup = Temp::new();
        FAIL.set(Some(stage));
        let result = review(&tmp, &backup, None).and_then(|pending| {
            let approved = pending.evidence();
            pending.authorize_truncation(approved)
        });
        assert!(result.is_err());
        assert_eq!(FAIL.get(), None);
        if matches!(
            stage,
            Preserve
                | BackupDataSync
                | BackupMetadataSync
                | BackupDirectorySync
                | Preserved
                | Truncate
        ) {
            assert_eq!(tmp.log(), damaged);
            assert!(tmp.open(Reopen, Always).is_err());
        } else {
            assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), damaged);
            assert_eq!(tmp.log(), original);
            tmp.open(Reopen, Never).unwrap().close().unwrap();
        }
    }
}

#[test]
fn stale_approval_or_unsafe_temporary_cannot_change_evidence() {
    let (tmp, record) = fixture(Effect::Del(vec![b"k"]));
    tmp.append(&record[..record.len() - 1]);
    let damaged = tmp.log();
    let first = Temp::new();
    let stale = review(&tmp, &first, None).unwrap().evidence();
    let second = Temp::new();
    let next = review(&tmp, &second, None).unwrap();
    assert_eq!(next.authorize_truncation(stale), Err(Error::RepairRefused));
    let third = Temp::new();
    let pending = review(&tmp, &third, None).unwrap();
    let approval = pending.evidence();
    symlink(tmp.0.join(files::META), tmp.0.join("data.meta.tmp")).unwrap();
    assert_eq!(
        pending.authorize_truncation(approval),
        Err(Error::UnsafePath)
    );
    assert_eq!(tmp.log(), damaged);
}
