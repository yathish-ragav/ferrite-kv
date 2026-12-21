use super::*;
use crate::metrics::{Field::*, Metrics};

fn observed(
    tmp: &Temp,
    mode: OpenMode,
    format: Format,
    policy: Durability,
    metrics: Arc<Metrics>,
    clock: Arc<Manual>,
) -> FileOwner {
    FileOwner::open_with_metrics(
        &tmp.0,
        mode,
        policy,
        ReplayOptions {
            format,
            limits: StorageLimits {
                max_entries: 2,
                max_payload_bytes: 100,
            },
            shards: ShardCount::new(1).unwrap(),
            policy: MemoryPolicy::default(),
        },
        clock,
        None,
        Some(metrics),
    )
    .unwrap()
}

#[test]
fn m7f_aof_recovery_append_apply_barrier_and_wire_isolation() {
    for format in [Format::V1, Format::V2] {
        for policy in [Always, Everysec, Never] {
            let tmp = Temp::new();
            let clock = Arc::new(Manual(AtomicU64::new(100)));
            let m = Arc::new(Metrics::persistent(format, policy));
            let mut owner = observed(&tmp, Initialize, format, policy, m.clone(), clock.clone());
            assert_eq!(m.get(AofBarriersTotal), 2); // initialization and recovery
            assert_eq!(m.get(AofReplayedRecordsTotal), 0);
            assert_eq!(m.get(AofAppendedSequence), 0);
            assert_eq!(m.get(AofSynchronizedSequence), 0);
            let at_apply = m.clone();
            before_apply(move || {
                assert_eq!(at_apply.get(AofAppendedSequence), 1);
                assert_eq!(at_apply.get(AofAppliedSequence), 0);
                assert_eq!(at_apply.get(AofAppendsTotal), 1);
                assert_eq!(at_apply.get(ResidentEntries), 0);
            });
            owner.set(b"k", b"sentinel").unwrap();
            let (prefix, installed) = owner.status().unwrap();
            assert_eq!(m.get(AofAppliedSequence), 1);
            assert_eq!(m.get(AofAppendedSequence), prefix.sequence);
            assert_eq!(
                m.get(AofSynchronizedSequence),
                installed.synchronized_sequence
            );
            assert_eq!(
                m.get(AofDirtyRecords),
                prefix.sequence - installed.synchronized_sequence
            );
            assert_eq!(m.get(AofEndBytes), prefix.end_offset);
            assert_eq!(m.get(ResidentChargeBytes), 265);
            let log = tmp.log();
            let marker = fs::read(tmp.0.join(files::META)).unwrap();
            let response = m.reply();
            let crate::protocol::Response::Bulk(body) = response else {
                panic!("expected bulk")
            };
            assert!(!body.windows(b"sentinel".len()).any(|w| w == b"sentinel"));
            assert_eq!(tmp.log(), log);
            assert_eq!(fs::read(tmp.0.join(files::META)).unwrap(), marker);
            assert_eq!(owner.status().unwrap(), (prefix, installed));
            assert_eq!(
                m.get(AofBarriersTotal),
                if policy == Always { 3 } else { 2 }
            );
            owner.close().unwrap();
            assert_eq!(m.get(AofBarriersTotal), if policy == Never { 2 } else { 3 });
            let next = Arc::new(Metrics::persistent(format, policy));
            let mut owner = observed(&tmp, Reopen, format, policy, next.clone(), clock);
            assert_eq!(next.get(AofReplayedRecordsTotal), 1);
            assert_eq!(next.get(AofAppendsTotal), 0);
            assert_eq!(next.get(AofBarriersTotal), 1);
            assert_eq!(next.get(AofAppendedSequence), 1);
            assert_eq!(next.get(AofAppliedSequence), 1);
            assert_eq!(next.get(AofSynchronizedSequence), 1);
            assert_eq!(next.get(AofDirtyRecords), 0);
            assert_eq!(next.get(ResidentChargeBytes), 265);
            assert_eq!(next.get(ExpiredRemovedTotal), 0);
            assert_eq!(next.get(EvictedLiveTotal), 0);
            assert_eq!(owner.get(b"k").unwrap().unwrap(), b"sentinel".as_slice());
            owner.close().unwrap();
        }
    }
}

#[test]
fn m7f_aof_fault_boundaries_do_not_invent_accept_apply_or_sync() {
    for stage in [Stage::Append, Stage::Apply, Stage::Applied, Stage::AofSync] {
        let tmp = Temp::new();
        let m = Arc::new(Metrics::persistent(Format::V1, Always));
        let mut owner = observed(
            &tmp,
            Initialize,
            Format::V1,
            Always,
            m.clone(),
            Arc::new(Manual(AtomicU64::new(10))),
        );
        FAIL.set(Some(stage));
        assert!(owner.set(b"k", b"v").is_err());
        assert_eq!(FAIL.get(), None);
        let appended = u64::from(stage != Stage::Append);
        let applied = u64::from(matches!(stage, Stage::Applied | Stage::AofSync));
        assert_eq!(m.get(AofAppendsTotal), appended);
        assert_eq!(m.get(AofAppendedSequence), appended);
        assert_eq!(m.get(AofAppliedSequence), applied);
        assert_eq!(m.get(ResidentEntries), applied);
        assert_eq!(m.get(AofSynchronizedSequence), 0);
        assert_eq!(m.get(AofDirtyRecords), appended);
        assert_eq!(m.get(AofBarriersTotal), 2);
        assert_eq!(
            m.get(AofBarrierFailuresTotal),
            u64::from(stage == Stage::AofSync)
        );
        assert!(owner.get(b"k").is_err());
        drop(owner);
        let reopened = Arc::new(Metrics::persistent(Format::V1, Always));
        let mut owner = observed(
            &tmp,
            Reopen,
            Format::V1,
            Always,
            reopened.clone(),
            Arc::new(Manual(AtomicU64::new(10))),
        );
        assert_eq!(reopened.get(AofReplayedRecordsTotal), appended);
        assert_eq!(owner.get(b"k").unwrap().is_some(), appended == 1);
        owner.close().unwrap();
    }
    let tmp = Temp::new();
    let m = Arc::new(Metrics::persistent(Format::V1, Never));
    let mut owner = observed(
        &tmp,
        Initialize,
        Format::V1,
        Never,
        m.clone(),
        Arc::new(Manual(AtomicU64::new(10))),
    );
    let baseline = m.get(AofEndBytes);
    WRITES.with_borrow_mut(|actions| {
        actions.extend([Action::Short(2), Action::Fail(nix::libc::EIO)])
    });
    assert!(owner.set(b"k", b"v").is_err());
    assert!(WRITES.with_borrow(|actions| actions.is_empty()));
    assert_eq!(m.get(AofAppendsTotal), 0);
    assert_eq!(m.get(AofEndBytes), baseline);
    assert_eq!(tmp.log().len() as u64, baseline + 2);
    assert_eq!(m.get(ResidentEntries), 0);
}

#[test]
fn m7f_persistent_committed_expiry_eviction_rejection_and_partial_composite() {
    let tmp = Temp::new();
    let clock = Arc::new(Manual(AtomicU64::new(100)));
    let m = Arc::new(Metrics::persistent(Format::V2, Never));
    let mut owner = FileOwner::open_with_metrics(
        &tmp.0,
        Initialize,
        Never,
        ReplayOptions {
            format: Format::V2,
            limits: StorageLimits {
                max_entries: 2,
                max_payload_bytes: 20,
            },
            shards: ShardCount::new(1).unwrap(),
            policy: MemoryPolicy::sampled_lru(1000).unwrap(),
        },
        clock.clone(),
        None,
        Some(m.clone()),
    )
    .unwrap();
    owner.set(b"a", b"v").unwrap();
    owner.set(b"b", b"v").unwrap();
    owner.set(b"c", b"v").unwrap();
    assert_eq!(m.get(EvictedLiveTotal), 1);
    assert_eq!(m.get(AofAppendsTotal), 3);
    owner.expire(b"b", 1).unwrap();
    clock.set(1101);
    owner.set(b"d", b"v").unwrap();
    assert_eq!(m.get(ExpiredRemovedTotal), 1);
    assert_eq!(m.get(EvictedLiveTotal), 1);
    assert_eq!(m.get(AofAppendsTotal), 5);
    assert_eq!(
        owner.set(b"x", &[0; 21]),
        Err(Error::Rejected(Rejection::Storage(
            StorageError::PayloadLimitExceeded
        )))
    );
    assert_eq!(m.get(StoragePayloadRejectedTotal), 1);
    assert_eq!(m.get(AofAppendsTotal), 5);
    owner.expire(b"c", 1).unwrap();
    clock.set(2102);
    assert_eq!(owner.maintain().unwrap(), 1);
    assert_eq!(m.get(MaintenanceCyclesTotal), 1);
    assert_eq!(m.get(MaintenanceInspectedTotal), 1);
    assert_eq!(m.get(MaintenanceRemovedTotal), 1);
    assert_eq!(m.get(ExpiredRemovedTotal), 2);
    assert_eq!(m.get(ResidentEntries), 1);
    owner.set(b"e", b"v").unwrap();
    let sequence = m.get(AofAppliedSequence);
    let at_partial = m.clone();
    fail_partial_apply_after(move || {
        assert_eq!(at_partial.get(AofAppendedSequence), sequence + 1);
        assert_eq!(at_partial.get(AofAppliedSequence), sequence);
        assert_eq!(at_partial.get(ResidentEntries), 2);
        assert_eq!(at_partial.get(EvictedLiveTotal), 1);
    });
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.set(b"f", b"v"))).is_err()
    );
    assert_eq!(m.get(ResidentEntries), 2);
    assert_eq!(m.get(EvictedLiveTotal), 1);
    assert_eq!(m.get(AofAppliedSequence), sequence);
}
