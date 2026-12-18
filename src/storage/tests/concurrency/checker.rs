//! Sequential specification for small, complete histories. No storage calls.
use std::collections::BTreeMap;

use bytes::Bytes;

use crate::storage::{StorageError, StorageLimits};

pub(super) const MAX_OPS: usize = 7;
pub(super) type Entries = BTreeMap<Bytes, Bytes>;

#[derive(Debug)]
pub(super) enum Op {
    Set(&'static [u8], &'static [u8]),
    Get(&'static [u8]),
    Del(Vec<Bytes>),
    Exists(Vec<Bytes>),
    DbSize,
}

#[derive(Debug, PartialEq)]
pub(super) enum Reply {
    Write(Result<(), StorageError>),
    Value(Option<Bytes>),
    Count(usize),
}

#[derive(Debug)]
pub(super) struct Record {
    pub start: usize,
    pub end: usize,
    pub op: Op,
    pub reply: Reply,
}

pub(super) fn payload(entries: &Entries) -> usize {
    entries.iter().map(|(k, v)| k.len() + v.len()).sum()
}

fn apply(entries: &mut Entries, limits: StorageLimits, op: &Op) -> Reply {
    match op {
        Op::Set(key, value) => {
            // Assess the entire proposed database, without incremental charges.
            let mut next = entries.clone();
            next.insert(Bytes::from_static(key), Bytes::from_static(value));
            if next.len() > limits.max_entries {
                Reply::Write(Err(StorageError::EntryLimitExceeded))
            } else if payload(&next) > limits.max_payload_bytes {
                Reply::Write(Err(StorageError::PayloadLimitExceeded))
            } else {
                *entries = next;
                Reply::Write(Ok(()))
            }
        }
        Op::Get(key) => Reply::Value(entries.get(*key).cloned()),
        Op::Del(keys) => {
            let before = entries.len();
            entries.retain(|key, _| !keys.contains(key));
            Reply::Count(before - entries.len())
        }
        Op::Exists(keys) => Reply::Count(keys.iter().filter(|k| entries.contains_key(*k)).count()),
        Op::DbSize => Reply::Count(entries.len()),
    }
}

pub(super) fn admits(
    limits: StorageLimits,
    initial: &Entries,
    history: &[Record],
    observed: &Entries,
) -> bool {
    // At most sum(7! / (7-k)!, k=0..7) = 13,700 nodes including the root.
    // Reject invalid input explicitly, separately from a negative search result.
    assert!(history.len() <= MAX_OPS, "history exceeds search bound");
    assert!(initial.len() <= limits.max_entries && payload(initial) <= limits.max_payload_bytes);
    let mut events = Vec::new();
    for record in history {
        assert!(record.start < record.end);
        events.extend([record.start, record.end]);
    }
    events.sort_unstable();
    assert!(events.into_iter().eq(0..2 * history.len()));
    search(
        limits,
        initial,
        &history.iter().collect::<Vec<_>>(),
        observed,
    )
}

fn search(
    limits: StorageLimits,
    entries: &Entries,
    remaining: &[&Record],
    observed: &Entries,
) -> bool {
    if remaining.is_empty() {
        return entries == observed;
    }
    for (i, candidate) in remaining.iter().enumerate() {
        // All calls that finished before this invocation must already be placed.
        if remaining.iter().any(|other| other.end < candidate.start) {
            continue;
        }
        let mut next = entries.clone();
        if apply(&mut next, limits, &candidate.op) != candidate.reply {
            continue;
        }
        let mut rest = remaining.to_vec();
        rest.remove(i);
        if search(limits, &next, &rest, observed) {
            return true;
        }
    }
    false
}

mod tests {
    use super::{Op::*, Reply::*, *};

    const LIMITS: StorageLimits = StorageLimits {
        max_entries: 1,
        max_payload_bytes: 2,
    };

    fn record(start: usize, end: usize, op: Op, reply: Reply) -> Record {
        Record {
            start,
            end,
            op,
            reply,
        }
    }

    fn live() -> Entries {
        Entries::from([("k".into(), "v".into())])
    }

    #[test]
    fn sequential_write_and_read_require_the_matching_final_state() {
        let history = [
            record(0, 1, Set(b"k", b"v"), Write(Ok(()))),
            record(2, 3, Get(b"k"), Value(Some("v".into()))),
        ];
        assert!(admits(LIMITS, &Entries::new(), &history, &live()));
        assert!(!admits(LIMITS, &Entries::new(), &history, &Entries::new()));
    }

    #[test]
    fn overlapping_calls_allow_both_write_orders_and_backtracking() {
        let history = [
            record(0, 5, Set(b"k", b"v"), Write(Ok(()))),
            record(1, 4, Set(b"k", b""), Write(Ok(()))),
            record(2, 3, DbSize, Count(1)),
        ];
        // For either winner, DBSIZE may occur between or after the writes.
        let empty_value = Entries::from([("k".into(), Bytes::new())]);
        assert!(admits(LIMITS, &Entries::new(), &history, &empty_value));
        assert!(admits(LIMITS, &Entries::new(), &history, &live()));
    }

    #[test]
    fn rejects_impossible_read_and_respects_completion_before_invocation() {
        let mut history = [
            record(0, 2, Set(b"k", b"v"), Write(Ok(()))),
            record(1, 3, Get(b"k"), Value(Some(Bytes::new()))),
        ];
        assert!(!admits(LIMITS, &Entries::new(), &history, &live()));
        history[1].reply = Value(None);
        assert!(admits(LIMITS, &Entries::new(), &history, &live()));
        history[0].end = 1;
        history[1].start = 2;
        assert!(!admits(LIMITS, &Entries::new(), &history, &live()));
    }

    #[test]
    fn cannot_remove_one_entry_twice() {
        let history = [
            record(0, 2, Del(vec!["k".into(), "k".into()]), Count(1)),
            record(1, 3, Del(vec!["k".into()]), Count(1)),
        ];
        assert!(!admits(LIMITS, &live(), &history, &Entries::new()));
    }

    #[test]
    fn snapshots_must_place_the_same_atomic_delete_consistently() {
        let limits = StorageLimits {
            max_entries: 2,
            max_payload_bytes: 2,
        };
        let initial = Entries::from([("a".into(), Bytes::new()), ("b".into(), Bytes::new())]);
        for (seen, size, legal) in [
            (3, 0, true),  // deletion between the two reads
            (1, 0, false), // partial EXISTS
            (3, 1, false), // partial DBSIZE
            (0, 2, false), // individually possible but in reverse order
        ] {
            let history = [
                record(0, 5, Del(vec!["a".into(), "b".into()]), Count(2)),
                record(
                    1,
                    2,
                    Exists(vec!["a".into(), "b".into(), "a".into()]),
                    Count(seen),
                ),
                record(3, 4, DbSize, Count(size)),
            ];
            assert_eq!(
                admits(limits, &initial, &history, &Entries::new()),
                legal,
                "{history:?}"
            );
        }
    }

    #[test]
    fn rejects_over_admission_and_changes_after_a_failed_overwrite() {
        let extra = record(0, 1, Set(b"", b""), Write(Ok(())));
        let mut overfull = live();
        overfull.insert(Bytes::new(), Bytes::new());
        assert!(!admits(LIMITS, &live(), &[extra], &overfull));

        let mut history = [
            record(
                0,
                1,
                Set(b"k", b"vv"),
                Write(Err(StorageError::PayloadLimitExceeded)),
            ),
            record(2, 3, Get(b"k"), Value(Some("v".into()))),
        ];
        assert!(admits(LIMITS, &live(), &history, &live()));
        history[1].reply = Value(Some("vv".into()));
        assert!(!admits(LIMITS, &live(), &history, &live()));
    }
}
