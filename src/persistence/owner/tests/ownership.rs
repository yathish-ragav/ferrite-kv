use super::*;
use crate::persistence::{VersionedEffect, encode_record_versioned};

fn open(tmp: &Temp, mode: OpenMode, format: Format, policy: Durability) -> Result<FileOwner> {
    FileOwner::open_versioned(&tmp.0, mode, policy, memory::options(format, false))
}

fn assert_busy(tmp: &Temp, format: Format) {
    assert!(matches!(open(tmp, Reopen, format, Never), Err(Error::Busy)));
}

#[test]
fn inherited_lock_checked_close_releases_before_last_descriptor() {
    for format in [Format::V1, Format::V2] {
        for policy in [Always, Everysec, Never] {
            let tmp = Temp::new();
            let mut db = open(&tmp, Initialize, format, policy).unwrap();
            let inherited = db.journal.dir.clone_lock();
            db.set(b"k", b"v").unwrap();
            assert_busy(&tmp, format);
            assert_busy(&tmp, format);
            db.close().unwrap();
            let mut reopened = open(&tmp, Reopen, format, Always).unwrap();
            assert_eq!(reopened.get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
            drop(inherited);
            assert_busy(&tmp, format);
            reopened.close().unwrap();
        }
    }
}

#[test]
fn inherited_lock_early_recovery_failure_and_unwind_release() {
    for format in [Format::V1, Format::V2] {
        let tmp = Temp::new();
        open(&tmp, Initialize, format, Always)
            .unwrap()
            .close()
            .unwrap();
        let options = memory::options(format, false);
        for unwind in [false, true] {
            let mut dir = Directory::acquire(&tmp.0, false, format).unwrap();
            let inherited = dir.clone_lock();
            let aof = dir.open_aof(false).unwrap();
            let meta = dir.read_meta().unwrap();
            let before = tmp.log();
            let metadata = fs::read(tmp.0.join(files::META)).unwrap();
            if unwind {
                dir.progress = Some(Box::new(|| panic!("injected recovery unwind")));
                assert!(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        FileOwner::recover(dir, aof, meta, Always, options, SystemClock)
                    }))
                    .is_err()
                );
            } else {
                FAIL.set(Some(Stage::Replay));
                assert!(matches!(
                    FileOwner::recover(dir, aof, meta, Always, options, SystemClock),
                    Err(Error::Io(io::ErrorKind::Other))
                ));
            }
            assert_eq!(tmp.log(), before);
            assert_eq!(fs::read(tmp.0.join(files::META)).unwrap(), metadata);
            let reopened = open(&tmp, Reopen, format, Never).unwrap();
            drop(inherited);
            assert_busy(&tmp, format);
            reopened.close().unwrap();
        }
    }
}

#[test]
fn inherited_lock_fatal_owner_holds_until_disposal() {
    for format in [Format::V1, Format::V2] {
        for checked_close in [false, true] {
            let tmp = Temp::new();
            let mut db = open(&tmp, Initialize, format, Always).unwrap();
            let inherited = db.journal.dir.clone_lock();
            db.set(b"k", b"v").unwrap();
            FAIL.set(Some(Stage::Append));
            assert!(db.del(&[b"k"]).is_err());
            assert_eq!(db.dbsize(), Err(Error::Stopped));
            assert_busy(&tmp, format);
            let before = tmp.log();
            let metadata = fs::read(tmp.0.join(files::META)).unwrap();
            if checked_close {
                assert_eq!(db.close(), Err(Error::Stopped));
            } else {
                drop(db);
            }
            assert_eq!(tmp.log(), before);
            assert_eq!(fs::read(tmp.0.join(files::META)).unwrap(), metadata);
            let mut reopened = open(&tmp, Reopen, format, Always).unwrap();
            assert_eq!(reopened.get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
            drop(inherited);
            assert_busy(&tmp, format);
            reopened.close().unwrap();
        }
    }
}

#[test]
fn inherited_lock_repair_holds_both_locks_and_releases_on_disposal() {
    for format in [Format::V1, Format::V2] {
        for disposition in 0..3 {
            let tmp = Temp::new();
            let backup = Temp::new();
            let mut db = open(&tmp, Initialize, format, Always).unwrap();
            db.set(b"k", b"v").unwrap();
            let (prefix, metadata) = db.status().unwrap();
            db.close().unwrap();
            let record = encode_record_versioned(
                format,
                2,
                metadata.floor,
                prefix.checksum,
                &VersionedEffect::Legacy(Effect::Del(vec![b"k"])),
            )
            .unwrap();
            tmp.append(&record[..record.len() - 1]);
            let damaged = tmp.log();
            let review = RepairReview::inspect_versioned(
                &tmp.0,
                &backup.0,
                memory::options(format, false),
                None,
            )
            .unwrap();
            let (inherited, backup_inherited) = review.clone_locks();
            assert_busy(&tmp, format);
            assert!(matches!(
                Directory::acquire(&backup.0, false, format),
                Err(Error::Busy)
            ));
            let mut approval = review.evidence();
            match disposition {
                0 => drop(review),
                1 => {
                    approval.tail_crc ^= 1;
                    assert_eq!(
                        review.authorize_truncation(approval),
                        Err(Error::RepairRefused)
                    );
                }
                _ => review.authorize_truncation(approval).unwrap(),
            }
            assert_eq!(fs::read(backup.0.join("original.aof")).unwrap(), damaged);
            let preservation = Directory::acquire(&backup.0, false, format).unwrap();
            let primary = Directory::acquire(&tmp.0, false, format).unwrap();
            drop((inherited, backup_inherited));
            assert_busy(&tmp, format);
            assert!(matches!(
                Directory::acquire(&backup.0, false, format),
                Err(Error::Busy)
            ));
            preservation.close().unwrap();
            primary.close().unwrap();
            if disposition == 2 {
                let mut reopened = open(&tmp, Reopen, format, Always).unwrap();
                assert_eq!(reopened.get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
                reopened.close().unwrap();
            } else {
                assert_eq!(tmp.log(), damaged);
                assert!(matches!(
                    open(&tmp, Reopen, format, Always),
                    Err(Error::Replay(_))
                ));
            }
        }
    }
}
