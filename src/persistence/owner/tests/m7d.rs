//! Additional M7D cases. Keep the original fault and crash tests intact.
use super::*;
use crate::storage::exclusive::tests::{Residents, fail_reservation, snapshot};

pub(super) const CASES: [(Format, bool); 3] =
    [(Format::V1, false), (Format::V2, false), (Format::V2, true)];
pub(super) const POLICIES: [Durability; 3] = [Always, Everysec, Never];

pub(super) fn options(format: Format, composite: bool) -> ReplayOptions {
    ReplayOptions {
        format,
        shards: ShardCount::new(1).unwrap(),
        limits: StorageLimits::default(),
        policy: if composite {
            MemoryPolicy::sampled_lru(259).unwrap()
        } else {
            MemoryPolicy::noeviction(None).unwrap()
        },
    }
}

pub(super) fn installed(tmp: &Temp, format: Format) -> Metadata {
    Metadata::decode_versioned(format, &fs::read(tmp.0.join(files::META)).unwrap()).unwrap()
}

// Independent bitwise CRC and literal canonical payload, with fixed wire offsets.
pub(in crate::persistence) fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |mut crc, byte| {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0x82f63b78 } else { 0 };
        }
        crc
    })
}

pub(in crate::persistence) fn raw_record(
    format: Format,
    seq: u64,
    time: u64,
    previous: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut bytes = match format {
        Format::V1 => b"FKR1".to_vec(),
        Format::V2 => b"FKR2".to_vec(),
    };
    bytes.extend(seq.to_be_bytes());
    bytes.extend(time.to_be_bytes());
    bytes.extend(u32::try_from(payload.len()).unwrap().to_be_bytes());
    bytes.extend(previous.to_be_bytes());
    bytes.extend(crc(&bytes).to_be_bytes());
    bytes.extend(payload);
    bytes.extend(crc(&bytes).to_be_bytes());
    bytes
}

pub(super) fn candidate(format: Format, composite: bool, before: Prefix, time: u64) -> Vec<u8> {
    let payload: &[u8] = if composite {
        b"*4\r\n$8\r\nEVICTSET\r\n$1\r\na\r\n$1\r\nb\r\n$2\r\n\0\xff\r\n"
    } else {
        b"*3\r\n$3\r\nSET\r\n$1\r\nb\r\n$2\r\n\0\xff\r\n"
    };
    raw_record(format, before.sequence + 1, time, before.checksum, payload)
}

pub(super) fn copy_pair(source: &Temp, bytes: &[u8]) -> Temp {
    let copy = Temp::new();
    for name in ["owner.lock", files::META, files::AOF] {
        fs::copy(source.0.join(name), copy.0.join(name)).unwrap();
    }
    fs::write(copy.0.join(files::AOF), bytes).unwrap();
    copy
}

fn open(
    tmp: &Temp,
    mode: OpenMode,
    policy: Durability,
    settings: ReplayOptions,
    clock: &Arc<Manual>,
) -> Result<FileOwner> {
    FileOwner::open_observed_versioned(&tmp.0, mode, policy, settings, clock.clone(), None)
}

fn fixture(
    settings: ReplayOptions,
    policy: Durability,
) -> (Temp, Arc<Manual>, FileOwner, Prefix, Metadata, Vec<u8>) {
    let tmp = Temp::new();
    let clock = Arc::new(Manual::default());
    clock.set(100);
    let mut db = open(&tmp, Initialize, Always, settings, &clock).unwrap();
    db.set(b"a", b"x").unwrap();
    db.expire(b"a", 1).unwrap();
    db.close().unwrap();
    let db = open(&tmp, Reopen, policy, settings, &clock).unwrap();
    let (prefix, meta) = db.status().unwrap();
    let bytes = tmp.log();
    EVENTS.with_borrow_mut(Vec::clear);
    (tmp, clock, db, prefix, meta, bytes)
}

pub(super) fn expected_state(composite: bool, complete: bool, live: bool) -> Residents {
    let mut rows = Residents::new();
    if live && !(composite && complete) {
        rows.insert(b"a".to_vec(), (b"x".to_vec(), Some(1100)));
    }
    if complete {
        rows.insert(b"b".to_vec(), (b"\0\xff".to_vec(), None));
    }
    rows
}

fn check_reopen(
    tmp: &Temp,
    settings: ReplayOptions,
    clock: &Arc<Manual>,
    complete: bool,
    composite: bool,
) {
    let mut db = open(tmp, Reopen, Never, settings, clock).unwrap();
    assert_eq!(
        snapshot(&mut db.store),
        expected_state(composite, complete, true)
    );
    db.close().unwrap();
}

fn assert_marker(meta: Metadata, previous: Metadata, record: &[u8], covered: bool, floor: u64) {
    let expected = if covered {
        Metadata {
            floor,
            synchronized_sequence: previous.synchronized_sequence + 1,
            synchronized_end: previous.synchronized_end + record.len() as u64,
            synchronized_crc: crc(&record[..record.len() - 4]),
            ..previous
        }
    } else {
        Metadata { floor, ..previous }
    };
    assert_eq!(meta, expected);
}

#[test]
fn owner_fault_matrix() {
    use Stage::*;
    for (format, composite) in CASES {
        let settings = options(format, composite);
        for policy in POLICIES {
            eprintln!("R8 {format:?} composite={composite} {policy:?}");
            let mut stages = vec![Encode, Append, Apply, Applied, Release];
            if composite {
                stages.push(PartialApply);
            }
            if policy == Always {
                stages.extend([AofSync, MetadataWrite, MetadataSync, Replace, DirectorySync]);
            }
            for stage in stages {
                let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
                let record = candidate(format, composite, prefix, 100);
                FAIL.set(Some(stage));
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    db.set(b"b", b"\0\xff")
                }));
                assert_eq!(FAIL.get(), None, "{stage:?}");
                if stage == PartialApply {
                    assert!(result.is_err());
                } else {
                    assert_eq!(result.unwrap(), Err(Error::Io(io::ErrorKind::Other)));
                }
                let complete = !matches!(stage, Encode | Append);
                let covered = policy == Always && matches!(stage, DirectorySync | Release);
                assert_eq!(
                    tmp.log(),
                    if complete {
                        [bytes.as_slice(), &record].concat()
                    } else {
                        bytes
                    }
                );
                assert_marker(installed(&tmp, format), meta, &record, covered, 100);
                assert_eq!(db.get(b"a"), Err(Error::Stopped));
                assert_eq!(db.set(b"c", b"v"), Err(Error::Stopped));
                assert_eq!(db.close(), Err(Error::Stopped));
                check_reopen(&tmp, settings, &clock, complete, composite);
            }
            let mut preparation = vec!["bucket", "key", "value"];
            if composite {
                preparation.extend(["index", "index_handle", "victim_effect"]);
            }
            for stage in preparation {
                let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
                fail_reservation(stage);
                assert_eq!(
                    db.set(b"b", b"\0\xff"),
                    Err(Error::Rejected(Rejection::Storage(
                        StorageError::ReservationFailed
                    )))
                );
                assert_eq!(db.status().unwrap(), (prefix, meta));
                assert_eq!(
                    snapshot(&mut db.store),
                    expected_state(composite, false, true)
                );
                assert_eq!(tmp.log(), bytes);
                db.set(b"b", b"\0\xff").unwrap();
                assert_eq!(
                    tmp.log(),
                    [bytes.as_slice(), &candidate(format, composite, prefix, 100)].concat()
                );
                db.close().unwrap();
                check_reopen(&tmp, settings, &clock, true, composite);
            }
            let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
            db.set(b"b", b"\0\xff").unwrap();
            let record = candidate(format, composite, prefix, 100);
            FAIL.set(Some(Close));
            assert_eq!(db.close(), Err(Error::Io(io::ErrorKind::Other)));
            assert_eq!(FAIL.get(), None);
            assert_eq!(tmp.log(), [bytes.as_slice(), &record].concat());
            assert_marker(installed(&tmp, format), meta, &record, policy != Never, 100);
            if policy == Never {
                assert!(!EVENTS.with_borrow(|e| e.contains(&AofSync)));
            }
            check_reopen(&tmp, settings, &clock, true, composite);
            for stage in [MetadataWrite, MetadataSync, Replace, DirectorySync] {
                let (tmp, clock, mut db, _, meta, bytes) = fixture(settings, policy);
                clock.set(200);
                FAIL.set(Some(stage));
                if composite {
                    assert!(db.set(b"b", b"\0\xff").is_err());
                } else {
                    assert!(db.expire(b"a", 2).is_err());
                }
                assert_eq!(FAIL.get(), None);
                assert_eq!(tmp.log(), bytes);
                assert_eq!(
                    installed(&tmp, format),
                    Metadata {
                        floor: if stage == DirectorySync { 200 } else { 100 },
                        ..meta
                    }
                );
                assert_eq!(db.get(b"a"), Err(Error::Stopped));
                drop(db);
                clock.set(100);
                check_reopen(&tmp, settings, &clock, false, composite);
            }
            for stage in [AofSync, MetadataWrite, MetadataSync, Replace, DirectorySync] {
                if policy != Everysec {
                    continue;
                }
                for drain in [false, true] {
                    let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
                    NOW.set(Some(Instant::now()));
                    db.set(b"b", b"\0\xff").unwrap();
                    let record = candidate(format, composite, prefix, 100);
                    FAIL.set(Some(stage));
                    if drain {
                        assert!(db.close().is_err());
                    } else {
                        NOW.set(db.sync_deadline().unwrap());
                        assert!(db.sync_if_due().is_err());
                        assert_eq!(db.get(b"b"), Err(Error::Stopped));
                        drop(db);
                    }
                    NOW.set(None);
                    assert_eq!(FAIL.get(), None);
                    assert_eq!(tmp.log(), [bytes.as_slice(), &record].concat());
                    assert_marker(
                        installed(&tmp, format),
                        meta,
                        &record,
                        stage == DirectorySync,
                        100,
                    );
                    check_reopen(&tmp, settings, &clock, true, composite);
                }
            }
        }
    }
}

#[test]
fn scripted_write_matrix() {
    use nix::libc::{EDQUOT, EINTR, EIO, ENOSPC};
    for (format, composite) in CASES {
        let settings = options(format, composite);
        for policy in POLICIES {
            for (actions, success, complete, partial) in [
                (
                    vec![Action::Short(3), Action::Fail(EINTR), Action::Short(4)],
                    true,
                    true,
                    false,
                ),
                (vec![Action::Short(0)], false, false, false),
                (vec![Action::Fail(EIO)], false, false, false),
                (vec![Action::Fail(ENOSPC)], false, false, false),
                (vec![Action::Fail(EDQUOT)], false, false, false),
                (
                    vec![Action::Short(37), Action::Fail(EIO)],
                    false,
                    false,
                    true,
                ),
                (vec![Action::Lost], false, true, false),
            ] {
                let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
                let record = candidate(format, composite, prefix, 100);
                WRITES.with_borrow_mut(|w| w.extend(actions));
                assert_eq!(db.set(b"b", b"\0\xff").is_ok(), success);
                assert!(WRITES.with_borrow(VecDeque::is_empty));
                let count = if complete {
                    record.len()
                } else if partial {
                    37
                } else {
                    0
                };
                let surviving = [bytes.as_slice(), &record[..count]].concat();
                assert_eq!(tmp.log(), surviving);
                assert_marker(
                    installed(&tmp, format),
                    meta,
                    &record,
                    success && policy == Always,
                    100,
                );
                if success {
                    db.close().unwrap();
                    if policy == Never {
                        assert!(!EVENTS.with_borrow(|e| e.contains(&Stage::AofSync)));
                    }
                } else {
                    assert_eq!(db.get(b"a"), Err(Error::Stopped));
                    assert_eq!(db.set(b"c", b"v"), Err(Error::Stopped));
                    assert_eq!(db.close(), Err(Error::Stopped));
                }
                if partial {
                    assert!(matches!(
                        open(&tmp, Reopen, policy, settings, &clock),
                        Err(Error::Replay(ReplayError {
                            kind: ReplayFailure::IncompleteTail,
                            ..
                        }))
                    ));
                    assert_eq!(tmp.log(), surviving);
                } else {
                    check_reopen(&tmp, settings, &clock, complete, composite);
                }
            }
        }
    }
}

#[test]
fn recovery_and_repair_fault_matrix() {
    use Stage::*;
    for (format, composite) in CASES {
        let settings = options(format, composite);
        for policy in POLICIES {
            for stage in [
                Replay,
                ScratchReserve,
                AofSync,
                MetadataWrite,
                MetadataSync,
                Replace,
                DirectorySync,
                Close,
            ] {
                let (tmp, clock, mut db, prefix, meta, _) = fixture(settings, Never);
                let record = candidate(format, composite, prefix, 100);
                db.set(b"b", b"\0\xff").unwrap();
                db.close().unwrap();
                let bytes = tmp.log();
                FAIL.set(Some(stage));
                assert!(
                    open(&tmp, Reopen, policy, settings, &clock)
                        .and_then(FileOwner::close)
                        .is_err(),
                    "{format:?} {policy:?} {stage:?}"
                );
                assert_eq!(FAIL.get(), None);
                assert_eq!(tmp.log(), bytes);
                assert_marker(
                    installed(&tmp, format),
                    meta,
                    &record,
                    matches!(stage, DirectorySync | Close),
                    100,
                );
                check_reopen(&tmp, settings, &clock, true, composite);
            }
            for stage in [
                PrologueWrite,
                PrologueSync,
                PrologueDirectory,
                MetadataWrite,
                MetadataSync,
                Replace,
                DirectorySync,
                Replay,
                ScratchReserve,
                AofSync,
            ] {
                let tmp = Temp::new();
                let clock = Arc::new(Manual::default());
                FAIL.set(Some(stage));
                assert!(
                    open(&tmp, Initialize, policy, settings, &clock).is_err(),
                    "{format:?} {policy:?} {stage:?}"
                );
                assert_eq!(FAIL.get(), None);
                let bytes = tmp.log();
                assert!(open(&tmp, Initialize, policy, settings, &clock).is_err());
                assert_eq!(tmp.log(), bytes);
                let reopened = open(&tmp, Reopen, policy, settings, &clock);
                if matches!(stage, DirectorySync | Replay | ScratchReserve | AofSync) {
                    let mut db = reopened.unwrap();
                    assert_eq!(snapshot(&mut db.store), Residents::new());
                    db.close().unwrap();
                } else {
                    assert!(reopened.is_err());
                }
                assert_eq!(tmp.log(), bytes);
            }
        }
        // Repair always performs its own covering recovery barrier, independent
        // of serving durability. Use a live witness (system time for repair).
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
            let tmp = Temp::new();
            let mut db = FileOwner::open_versioned(&tmp.0, Initialize, Always, settings).unwrap();
            db.set(b"a", b"x").unwrap();
            let (prefix, meta) = db.status().unwrap();
            db.close().unwrap();
            let original = tmp.log();
            let record = candidate(format, composite, prefix, meta.floor);
            let damaged = [original.as_slice(), &record[..record.len() - 1]].concat();
            let copy = copy_pair(&tmp, &damaged);
            let backup = Temp::new();
            FAIL.set(Some(stage));
            let result = RepairReview::inspect_versioned(&copy.0, &backup.0, settings, None)
                .and_then(|review| {
                    let approved = review.evidence();
                    review.authorize_truncation(approved)
                });
            assert!(result.is_err(), "{format:?} {composite} {stage:?}");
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
                assert_eq!(copy.log(), damaged);
                assert!(FileOwner::open_versioned(&copy.0, Reopen, Never, settings).is_err());
            } else {
                assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), damaged);
                assert_eq!(
                    fs::read(backup.0.join("original.meta")).unwrap(),
                    meta.encode_versioned(format).unwrap()
                );
                assert_eq!(copy.log(), original);
                FileOwner::open_versioned(&copy.0, Reopen, Never, settings)
                    .unwrap()
                    .close()
                    .unwrap();
            }
            assert_eq!(tmp.log(), original);
            assert_eq!(installed(&tmp, format), meta);
        }
    }
}

#[test]
fn offline_damage_and_restart_matrix() {
    for (format, composite) in CASES {
        let settings = options(format, composite);
        for policy in POLICIES {
            let (source, clock, mut db, prior, _, prefix_bytes) = fixture(settings, policy);
            NOW.set(Some(Instant::now()));
            db.set(b"b", b"\0\xff").unwrap();
            let (middle, _) = db.status().unwrap();
            db.expire(b"b", 1).unwrap();
            let (end, marker) = db.status().unwrap();
            drop(db); // Capture the dirty history without a shutdown barrier.
            NOW.set(None);
            let log = source.log();
            let metadata = fs::read(source.0.join(files::META)).unwrap();
            assert_eq!(marker, installed(&source, format));
            assert_eq!(
                &log[prior.end_offset as usize..middle.end_offset as usize],
                candidate(format, composite, prior, 100)
            );
            assert_eq!(
                marker.synchronized_sequence,
                if policy == Always {
                    end.sequence
                } else {
                    prior.sequence
                }
            );
            for boundary in [prior, middle, end] {
                let bytes = &log[..boundary.end_offset as usize];
                if boundary.sequence < marker.synchronized_sequence {
                    let copy = copy_pair(&source, bytes);
                    assert!(matches!(
                        open(&copy, Reopen, policy, settings, &clock),
                        Err(Error::Replay(_))
                    ));
                    assert_eq!(copy.log(), bytes);
                    assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), metadata);
                    continue;
                }
                for (shards, time, restart_policy) in [
                    (1, 1099, Always),
                    (3, 1100, Everysec),
                    (16, 1101, Never),
                    (64, 1, Never),
                ] {
                    let copy = copy_pair(&source, bytes);
                    clock.set(time);
                    let changed = ReplayOptions {
                        shards: ShardCount::new(shards).unwrap(),
                        policy: if format == Format::V2 && shards == 3 {
                            MemoryPolicy::sampled_lru(2000).unwrap()
                        } else {
                            MemoryPolicy::noeviction(Some(2000)).unwrap()
                        },
                        ..settings
                    };
                    let mut expected = expected_state(
                        composite,
                        boundary.sequence >= middle.sequence,
                        time <= 1100,
                    );
                    if boundary.sequence == end.sequence {
                        if time > 1100 {
                            expected.remove(b"b".as_slice());
                        } else {
                            expected.get_mut(b"b".as_slice()).unwrap().1 = Some(1100);
                        }
                    }
                    for _ in 0..2 {
                        let mut reopened =
                            open(&copy, Reopen, restart_policy, changed, &clock).unwrap();
                        assert_eq!(snapshot(&mut reopened.store), expected);
                        assert_eq!(reopened.status().unwrap().0, boundary);
                        assert_eq!(
                            installed(&copy, format).synchronized_sequence,
                            boundary.sequence
                        );
                        reopened.close().unwrap();
                        assert_eq!(copy.log(), bytes);
                    }
                    clock.set(100);
                }
            }
            let copy = copy_pair(&source, &log);
            let too_small = ReplayOptions {
                policy: MemoryPolicy::noeviction(Some(257)).unwrap(),
                ..settings
            };
            assert!(matches!(
                open(&copy, Reopen, policy, too_small, &clock),
                Err(Error::Replay(ReplayError {
                    kind: ReplayFailure::Storage(StorageError::MemoryLimitExceeded),
                    ..
                }))
            ));
            assert_eq!(copy.log(), log);
            assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), metadata);

            let mut corrupt = log.clone();
            corrupt[middle.end_offset as usize - 1] ^= 1;
            let malformed = raw_record(
                format,
                end.sequence + 1,
                100,
                end.checksum,
                b"*2\r\n$3\r\nSET\r\n$1\r\nz\r\n",
            );
            let wrong_sequence = raw_record(
                format,
                end.sequence + 2,
                100,
                end.checksum,
                b"*3\r\n$3\r\nSET\r\n$1\r\nz\r\n$1\r\nv\r\n",
            );
            let wrong_time = raw_record(
                format,
                end.sequence + 1,
                99,
                end.checksum,
                b"*3\r\n$3\r\nSET\r\n$1\r\nz\r\n$1\r\nv\r\n",
            );
            let other_format = if format == Format::V1 {
                Format::V2
            } else {
                Format::V1
            };
            let wrong_format = raw_record(
                other_format,
                end.sequence + 1,
                100,
                end.checksum,
                b"*3\r\n$3\r\nSET\r\n$1\r\nz\r\n$1\r\nv\r\n",
            );
            let tail = candidate(format, composite, end, 100);
            let mut damaged = vec![
                (
                    log[..marker.synchronized_end as usize - 1].to_vec(),
                    ReplayFailure::Codec(CodecError::SynchronizedPrefix),
                ),
                (corrupt, ReplayFailure::Codec(CodecError::Checksum)),
                (
                    [log.as_slice(), &tail[..37]].concat(),
                    ReplayFailure::IncompleteTail,
                ),
            ];
            for (record, kind) in [
                (malformed, CodecError::Effect),
                (wrong_sequence, CodecError::Sequence),
                (wrong_time, CodecError::Timestamp),
                (wrong_format, CodecError::Magic),
            ] {
                damaged.push((
                    [log.as_slice(), &record].concat(),
                    ReplayFailure::Codec(kind),
                ));
            }
            if format == Format::V2 {
                let invalid = raw_record(
                    format,
                    end.sequence + 1,
                    100,
                    end.checksum,
                    b"*4\r\n$8\r\nEVICTSET\r\n$1\r\nz\r\n$1\r\nc\r\n$1\r\nv\r\n",
                );
                damaged.push((
                    [log.as_slice(), &invalid].concat(),
                    ReplayFailure::InvalidHistory,
                ));
            }
            for (bytes, kind) in damaged {
                let copy = copy_pair(&source, &bytes);
                let error = open(&copy, Reopen, policy, settings, &clock).err().unwrap();
                assert!(
                    matches!(error, Error::Replay(ReplayError { kind: actual, .. }) if actual == kind),
                    "{format:?} {policy:?} expected {kind:?}, got {error:?}"
                );
                assert_eq!(copy.log(), bytes);
                assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), metadata);
            }
            let mut bad_marker = marker;
            bad_marker.synchronized_crc ^= 1;
            let copy = copy_pair(&source, &log);
            let bad = bad_marker.encode_versioned(format).unwrap();
            fs::write(copy.0.join(files::META), bad).unwrap();
            assert!(matches!(
                open(&copy, Reopen, policy, settings, &clock),
                Err(Error::Replay(ReplayError {
                    kind: ReplayFailure::Codec(CodecError::SynchronizedPrefix),
                    ..
                }))
            ));
            assert_eq!(copy.log(), log);
            assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), bad);
            let copy = copy_pair(&source, &log);
            let floor_bytes = Metadata {
                floor: 99,
                ..marker
            }
            .encode_versioned(format)
            .unwrap();
            fs::write(copy.0.join(files::META), floor_bytes).unwrap();
            assert!(matches!(
                open(&copy, Reopen, policy, settings, &clock),
                Err(Error::Replay(ReplayError {
                    kind: ReplayFailure::Codec(CodecError::Timestamp),
                    ..
                }))
            ));
            assert_eq!(copy.log(), log);
            assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), floor_bytes);
            if format == Format::V2 {
                let expired = raw_record(
                    format,
                    end.sequence + 1,
                    1101,
                    end.checksum,
                    b"*4\r\n$8\r\nEVICTSET\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\nv\r\n",
                );
                let bad_bytes = [log.as_slice(), &expired].concat();
                let copy = copy_pair(&source, &bad_bytes);
                let floor = Metadata {
                    floor: 1101,
                    ..marker
                }
                .encode_versioned(format)
                .unwrap();
                fs::write(copy.0.join(files::META), floor).unwrap();
                assert!(matches!(
                    open(&copy, Reopen, policy, settings, &clock),
                    Err(Error::Replay(ReplayError {
                        kind: ReplayFailure::InvalidHistory,
                        ..
                    }))
                ));
                assert_eq!(copy.log(), bad_bytes);
                assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), floor);
            }
            struct Unavailable;
            impl Clock for Unavailable {
                fn unix_ms(&self) -> Option<u64> {
                    None
                }
            }
            let copy = copy_pair(&source, &log);
            assert!(matches!(
                FileOwner::open_observed_versioned(
                    &copy.0,
                    Reopen,
                    policy,
                    settings,
                    Unavailable,
                    None
                ),
                Err(Error::Replay(ReplayError {
                    kind: ReplayFailure::ClockUnavailable,
                    ..
                }))
            ));
            assert_eq!(copy.log(), log);
            assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), metadata);
            assert_eq!(&log[..prior.end_offset as usize], prefix_bytes);
            assert_eq!(source.log(), log);
            assert_eq!(fs::read(source.0.join(files::META)).unwrap(), metadata);
        }
    }
}

#[test]
fn ordinary_preparation_and_noop_matrix() {
    for format in [Format::V1, Format::V2] {
        let settings = options(format, false);
        for policy in POLICIES {
            let (tmp, clock, mut db, prefix, meta, bytes) = fixture(settings, policy);
            NOW.set(Some(Instant::now()));
            for stage in ["targets", "effect", "link"] {
                fail_reservation(stage);
                let error = if stage == "link" {
                    db.set(b"b", b"v").unwrap();
                    // Link preparation is needed only for a permanent key.
                    db.expire(b"b", 1).unwrap_err()
                } else {
                    db.del(&[b"a"]).unwrap_err()
                };
                assert_eq!(
                    error,
                    Error::Rejected(Rejection::Storage(StorageError::ReservationFailed))
                );
                if stage != "link" {
                    assert_eq!(db.status().unwrap(), (prefix, meta));
                    assert_eq!(tmp.log(), bytes);
                    assert_eq!(snapshot(&mut db.store), expected_state(false, false, true));
                }
            }
            let before = db.status().unwrap();
            let before_bytes = tmp.log();
            assert_eq!(db.del(&[b"missing"]), Ok(0));
            assert_eq!(db.expire(b"missing", 1), Ok(false));
            assert_eq!(db.status().unwrap(), before);
            assert_eq!(tmp.log(), before_bytes);
            db.close().unwrap();
            NOW.set(None);
            let mut db = open(&tmp, Reopen, Never, settings, &clock).unwrap();
            let mut expected = expected_state(false, false, true);
            expected.insert(b"b".to_vec(), (b"v".to_vec(), None));
            assert_eq!(snapshot(&mut db.store), expected);
            db.close().unwrap();
        }
    }
}

#[test]
fn repair_revalidation_preserves_source_pairs() {
    for (format, composite) in CASES {
        let settings = options(format, composite);
        let source = Temp::new();
        let mut db = FileOwner::open_versioned(&source.0, Initialize, Always, settings).unwrap();
        db.set(b"a", b"x").unwrap();
        let (prefix, meta) = db.status().unwrap();
        db.close().unwrap();
        let bytes = source.log();
        let metadata = fs::read(source.0.join(files::META)).unwrap();
        let record = candidate(format, composite, prefix, meta.floor);
        let damaged = [bytes.as_slice(), &record[..record.len() - 1]].concat();
        for change in [
            "approval",
            "backup_data",
            "backup_meta",
            "source_extent",
            "source_meta",
        ] {
            let copy = copy_pair(&source, &damaged);
            let backup = Temp::new();
            let pending =
                RepairReview::inspect_versioned(&copy.0, &backup.0, settings, None).unwrap();
            let mut approval = pending.evidence();
            match change {
                "approval" => approval.tail_crc ^= 1,
                "backup_data" => fs::write(backup.0.join("original.aof"), &bytes).unwrap(),
                "backup_meta" => fs::write(backup.0.join("original.meta"), b"changed").unwrap(),
                "source_extent" => copy.append(&[record.last().unwrap() ^ 1]),
                "source_meta" => fs::write(
                    copy.0.join(files::META),
                    Metadata {
                        floor: meta.floor + 1,
                        ..meta
                    }
                    .encode_versioned(format)
                    .unwrap(),
                )
                .unwrap(),
                _ => unreachable!(),
            }
            let before = copy.log();
            let before_meta = fs::read(copy.0.join(files::META)).unwrap();
            assert!(
                pending.authorize_truncation(approval).is_err(),
                "{format:?} {composite} {change}"
            );
            assert_eq!(copy.log(), before);
            assert_eq!(fs::read(copy.0.join(files::META)).unwrap(), before_meta);
            assert!(matches!(
                FileOwner::open_versioned(&copy.0, Reopen, Never, settings),
                Err(Error::Replay(_))
            ));
            assert_eq!(source.log(), bytes);
            assert_eq!(fs::read(source.0.join(files::META)).unwrap(), metadata);
        }
    }
}
