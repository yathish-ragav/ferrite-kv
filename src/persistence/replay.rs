use std::io::Read;

use super::{CodecError, Metadata, Prefix, PrefixError, Tail, prefix};
use crate::storage::{
    Clock, ExpireError, ShardCount, StorageError, StorageLimits, SystemClock,
    exclusive::{Exclusive, PrepareError},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayFailure {
    Codec(CodecError),
    Storage(StorageError),
    InvalidHistory,
    IncompleteTail,
    ClockUnavailable,
    Invariant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayError {
    pub last_valid: Option<Prefix>,
    pub kind: ReplayFailure,
}

impl From<PrefixError> for ReplayError {
    fn from(error: PrefixError) -> Self {
        Self {
            last_valid: error.last_valid,
            kind: ReplayFailure::Codec(error.kind),
        }
    }
}

impl From<PrepareError> for ReplayFailure {
    fn from(error: PrepareError) -> Self {
        match error {
            PrepareError::Storage(e) => Self::Storage(e),
            PrepareError::Format(e) => Self::Codec(e),
            PrepareError::InvalidHistory => Self::InvalidHistory,
            PrepareError::Expire(ExpireError::ClockUnavailable) => Self::ClockUnavailable,
            PrepareError::Expire(ExpireError::OutOfRange) | PrepareError::Invariant => {
                Self::Invariant
            }
        }
    }
}

impl std::fmt::Display for ReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AOF replay failed ({:?})", self.kind)?;
        if let Some(prefix) = self.last_valid {
            write!(
                f,
                " after sequence {} at offset {}",
                prefix.sequence, prefix.end_offset
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ReplayError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayReport {
    pub prefix: Prefix,
    pub floor: u64,
    pub residents: usize,
    pub payload_bytes: usize,
    pub volatile: usize,
}

/// Read-only semantic validation of a stable, measured stream. Requires a
/// clean end and a fresh system clock sample even for an empty database.
/// Discards the private state. No repair, publication or durability guarantee.
pub fn validate_replay(
    reader: impl Read,
    extent: u64,
    metadata: &[u8],
    limits: StorageLimits,
    shards: ShardCount,
) -> Result<ReplayReport, ReplayError> {
    let (mut owner, prefix) = replay(reader, extent, metadata, limits, shards, SystemClock)?;
    let (residents, payload_bytes, volatile) = owner.totals();
    Ok(ReplayReport {
        prefix,
        floor: owner.floor(),
        residents,
        payload_bytes,
        volatile,
    })
}

pub(crate) fn replay(
    reader: impl Read,
    extent: u64,
    metadata: &[u8],
    limits: StorageLimits,
    shards: ShardCount,
    clock: impl Clock + 'static,
) -> Result<(Exclusive, Prefix), ReplayError> {
    let metadata = Metadata::decode(metadata).map_err(|kind| PrefixError {
        last_valid: None,
        kind,
    })?;
    let (mut owner, scan) = replay_prefix(reader, extent, metadata, limits, shards, clock)?;
    let failure = |kind| ReplayError {
        last_valid: Some(scan.prefix),
        kind,
    };
    if scan.tail != Tail::Clean {
        return Err(failure(ReplayFailure::IncompleteTail));
    }
    owner
        .finish_replay(metadata.floor)
        .map_err(|error| failure(error.into()))?;
    Ok((owner, scan.prefix))
}

/// Historical state only. The saved floor and recovery clock must not be
/// applied before checking any candidate tail against its own timestamp.
pub(super) fn replay_prefix(
    reader: impl Read,
    extent: u64,
    metadata: Metadata,
    limits: StorageLimits,
    shards: ShardCount,
    clock: impl Clock + 'static,
) -> Result<(Exclusive, super::PrefixReport), ReplayError> {
    let mut owner = Exclusive::new(limits, shards, clock).map_err(|error| ReplayError {
        last_valid: None,
        kind: ReplayFailure::Storage(error),
    })?;
    let scan = prefix::scan(reader, extent, metadata, |previous, record| {
        owner
            .replay_record(record.header.time, &record.effect)
            .map_err(|error| ReplayError {
                last_valid: Some(previous),
                kind: error.into(),
            })
    })?;
    Ok((owner, scan))
}
