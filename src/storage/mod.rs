//! Bounded, binary-safe storage independent of command parsing and transport.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};

use bytes::Bytes;
use tokio::sync::{Mutex, MutexGuard};

#[cfg(test)]
mod tests;

pub const DEFAULT_SHARD_COUNT: usize = 16;
pub const MAX_SHARD_COUNT: usize = u64::BITS as usize;

/// Fixed storage topology, independent of the global admission limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardCount(usize);

impl ShardCount {
    /// Accept every count from 1 through 64.
    pub const fn new(count: usize) -> Option<Self> {
        if count > 0 && count <= MAX_SHARD_COUNT {
            Some(Self(count))
        } else {
            None
        }
    }

    pub const fn get(self) -> usize {
        self.0
    }
}

impl Default for ShardCount {
    fn default() -> Self {
        Self(DEFAULT_SHARD_COUNT)
    }
}

/// Positive, inclusive limits on live entries and their combined key and value bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageLimits {
    pub max_entries: usize,
    pub max_payload_bytes: usize,
}

impl Default for StorageLimits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_payload_bytes: 64 * 1024 * 1024,
        }
    }
}

impl StorageLimits {
    pub(crate) fn validate(self) -> Result<(), StorageError> {
        if self.max_entries == 0 || self.max_payload_bytes == 0 {
            return Err(StorageError::InvalidLimits);
        }
        Ok(())
    }
}

/// Construction and admission failures contain no caller-supplied data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    InvalidLimits,
    EntryLimitExceeded,
    PayloadLimitExceeded,
    ReservationFailed,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidLimits => "storage limits must be greater than zero",
            Self::EntryLimitExceeded => "storage entry limit exceeded",
            Self::PayloadLimitExceeded => "storage payload limit exceeded",
            Self::ReservationFailed => "storage reservation failed",
        })
    }
}

impl std::error::Error for StorageError {}

struct Entry {
    value: Bytes,
}

#[derive(Default)]
struct ShardState {
    entries: HashMap<Bytes, Entry>,
}

struct Shard {
    state: Mutex<ShardState>,
}

type ShardGuards<'a> = [Option<MutexGuard<'a, ShardState>>; MAX_SHARD_COUNT];

#[derive(Default, Clone, Copy)]
struct Accounting {
    entries: usize,
    // Sum of key.len() + entry.value.len() over all committed entries.
    payload_bytes: usize,
}

enum PreparedSet {
    Insert { key: Bytes, value: Bytes },
    Overwrite(Bytes),
}

impl ShardState {
    fn prepare_set(
        &mut self,
        key: &[u8],
        value: &[u8],
        insert: bool,
    ) -> Result<PreparedSet, StorageError> {
        if insert {
            self.entries
                .try_reserve(1)
                .map_err(|_| StorageError::ReservationFailed)?;
            Ok(PreparedSet::Insert {
                key: copy_payload(key)?,
                value: copy_payload(value)?,
            })
        } else {
            Ok(PreparedSet::Overwrite(copy_payload(value)?))
        }
    }
}

/// One independent database. Share through `Arc<Store>` when needed.
///
/// Acquire distinct shards in ascending order, then accounting if needed.
/// Waiting futures own their guards and have no logical reservations.
/// Mutations publish map changes and accounting together without suspension.
pub struct Store {
    limits: StorageLimits,
    routing: RandomState,
    shards: Vec<Shard>,
    accounting: Mutex<Accounting>,
}

impl Store {
    /// Reject either zero limit. Capacity grows on demand.
    pub fn new(limits: StorageLimits) -> Result<Self, StorageError> {
        Self::with_shard_count(limits, ShardCount::default())
    }

    /// Create a fixed set of empty shards sharing both admission ceilings.
    pub fn with_shard_count(
        limits: StorageLimits,
        shard_count: ShardCount,
    ) -> Result<Self, StorageError> {
        limits.validate()?;
        let mut shards = Vec::new();
        shards
            .try_reserve_exact(shard_count.get())
            .map_err(|_| StorageError::ReservationFailed)?;
        shards.resize_with(shard_count.get(), || Shard {
            state: Mutex::new(ShardState::default()),
        });
        Ok(Self {
            limits,
            routing: RandomState::new(),
            shards,
            accounting: Mutex::new(Accounting::default()),
        })
    }

    fn shard_index(&self, key: &[u8]) -> usize {
        (self.routing.hash_one(key) % self.shards.len() as u64) as usize
    }

    fn shard_mask(&self, keys: &[Bytes]) -> u64 {
        keys.iter()
            .fold(0, |mask, key| mask | (1u64 << self.shard_index(key)))
    }

    async fn lock_shards(&self, mut mask: u64) -> ShardGuards<'_> {
        let mut guards = std::array::from_fn(|_| None);
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            guards[i] = Some(self.shards[i].state.lock().await);
            mask &= mask - 1;
        }
        guards
    }

    /// Clone an immutable value handle under the lock. Only absence yields `None`.
    pub async fn get(&self, key: &[u8]) -> Option<Bytes> {
        let state = self.shards[self.shard_index(key)].state.lock().await;
        state.entries.get(key).map(|entry| entry.value.clone())
    }

    /// Copy only the visible bytes of a new key and each accepted value.
    /// On error the contents and logical accounting are unchanged.
    pub async fn set(&self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        let mut shard = self.shards[self.shard_index(key)].state.lock().await;
        let old_len = shard.entries.get(key).map(|entry| entry.value.len());
        {
            let current = self.accounting.lock().await;
            self.admit_set(*current, old_len, key.len(), value.len())?;
        }

        // Keep the key stable while allowing other shards to commit during
        // map growth and copying. No capacity was reserved by the first check.
        let prepared = shard.prepare_set(key, value, old_len.is_none());
        let mut current = self.accounting.lock().await;
        let next = self.admit_set(*current, old_len, key.len(), value.len())?;
        // A deterministic limit error takes precedence over a reservation failure.
        match prepared? {
            PreparedSet::Insert { key, value } => {
                shard.entries.insert(key, Entry { value });
            }
            PreparedSet::Overwrite(value) => {
                let entry = shard
                    .entries
                    .get_mut(key)
                    .expect("shard retained through SET");
                entry.value = value;
            }
        }
        *current = next;
        Ok(())
    }

    fn admit_set(
        &self,
        mut usage: Accounting,
        old_len: Option<usize>,
        key_len: usize,
        value_len: usize,
    ) -> Result<Accounting, StorageError> {
        if let Some(len) = old_len {
            usage.payload_bytes = release(usage.payload_bytes, len);
        } else {
            usage.entries = usage
                .entries
                .checked_add(1)
                .filter(|&count| count <= self.limits.max_entries)
                .ok_or(StorageError::EntryLimitExceeded)?;
            usage.payload_bytes = self.admit_bytes(usage.payload_bytes, key_len)?;
        }
        usage.payload_bytes = self.admit_bytes(usage.payload_bytes, value_len)?;
        Ok(usage)
    }

    fn admit_bytes(&self, used: usize, additional: usize) -> Result<usize, StorageError> {
        used.checked_add(additional)
            .filter(|&next| next <= self.limits.max_payload_bytes)
            .ok_or(StorageError::PayloadLimitExceeded)
    }

    /// Atomically remove present keys, counting each removal once.
    /// Missing keys and an empty argument list contribute zero.
    pub async fn del(&self, keys: &[Bytes]) -> usize {
        if keys.is_empty() {
            return 0;
        }
        let mut guards = self.lock_shards(self.shard_mask(keys)).await;
        let mut current = self.accounting.lock().await;
        let mut next = *current;
        let mut removed = 0;
        for key in keys {
            let shard = guards[self.shard_index(key)]
                .as_mut()
                .expect("shard in DEL mask");
            if let Some((stored_key, entry)) = shard.entries.remove_entry(key) {
                next.entries = next
                    .entries
                    .checked_sub(1)
                    .expect("removed entry was charged");
                let remaining = release(next.payload_bytes, stored_key.len());
                next.payload_bytes = release(remaining, entry.value.len());
                removed += 1;
            }
        }
        *current = next;
        removed
    }

    /// Count every present argument in one snapshot, including duplicates.
    /// An empty argument list returns zero.
    pub async fn exists(&self, keys: &[Bytes]) -> usize {
        if keys.is_empty() {
            return 0;
        }
        let guards = self.lock_shards(self.shard_mask(keys)).await;
        keys.iter()
            .filter(|key| {
                let shard = guards[self.shard_index(key)]
                    .as_ref()
                    .expect("shard in EXISTS mask");
                shard.entries.contains_key(*key)
            })
            .count()
    }

    /// Return the exact number of live entries.
    pub async fn dbsize(&self) -> usize {
        self.accounting.lock().await.entries
    }
}

// Both callers release only lengths taken from a charged entry under the lock.
fn release(used: usize, charged: usize) -> usize {
    used.checked_sub(charged)
        .expect("live payload must be included in storage accounting")
}

// A borrowed slice can refer to a much larger allocation. Reserve before copying
// so payload reservation failures can be reported before committing the write.
fn copy_payload(input: &[u8]) -> Result<Bytes, StorageError> {
    let mut owned = Vec::new();
    owned
        .try_reserve_exact(input.len())
        .map_err(|_| StorageError::ReservationFailed)?;
    owned.extend_from_slice(input);
    Ok(Bytes::from(owned))
}
