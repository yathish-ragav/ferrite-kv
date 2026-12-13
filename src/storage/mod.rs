//! Bounded, binary-safe storage independent of command parsing and transport.

use std::collections::HashMap;

use bytes::Bytes;
use tokio::sync::Mutex;

#[cfg(test)]
mod tests;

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
struct State {
    entries: HashMap<Bytes, Entry>,
    // Sum of key.len() + entry.value.len() over exactly the live entries.
    payload_bytes: usize,
}

/// One independent database. Share through `Arc<Store>` when needed.
///
/// Each operation takes one lock and never suspends after acquisition.
/// Dropping a future waiting for the lock leaves the database unchanged.
pub struct Store {
    limits: StorageLimits,
    state: Mutex<State>,
}

impl Store {
    /// Reject either zero limit. Capacity grows on demand.
    pub fn new(limits: StorageLimits) -> Result<Self, StorageError> {
        limits.validate()?;
        Ok(Self {
            limits,
            state: Mutex::new(State::default()),
        })
    }

    /// Clone an immutable value handle under the lock. Only absence yields `None`.
    pub async fn get(&self, key: &[u8]) -> Option<Bytes> {
        let state = self.state.lock().await;
        state.entries.get(key).map(|entry| entry.value.clone())
    }

    /// Copy only the visible bytes of a new key and each accepted value.
    /// On error the contents and logical accounting are unchanged.
    pub async fn set(&self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        let mut state = self.state.lock().await;
        let used = state.payload_bytes;
        if let Some(entry) = state.entries.get_mut(key) {
            let retained = release(used, entry.value.len());
            let next = self.admit_bytes(retained, value.len())?;
            entry.value = copy_payload(value)?;
            state.payload_bytes = next;
        } else {
            if state.entries.len() >= self.limits.max_entries {
                return Err(StorageError::EntryLimitExceeded);
            }
            let with_key = self.admit_bytes(used, key.len())?;
            let next = self.admit_bytes(with_key, value.len())?;
            state
                .entries
                .try_reserve(1)
                .map_err(|_| StorageError::ReservationFailed)?;
            let key = copy_payload(key)?;
            let value = copy_payload(value)?;
            state.entries.insert(key, Entry { value });
            state.payload_bytes = next;
        }
        Ok(())
    }

    fn admit_bytes(&self, used: usize, additional: usize) -> Result<usize, StorageError> {
        used.checked_add(additional)
            .filter(|&next| next <= self.limits.max_payload_bytes)
            .ok_or(StorageError::PayloadLimitExceeded)
    }

    /// Atomically remove present keys, counting each removal once.
    /// Missing keys and an empty argument list contribute zero.
    pub async fn del(&self, keys: &[Bytes]) -> usize {
        let mut state = self.state.lock().await;
        let mut removed = 0;
        for key in keys {
            if let Some((stored_key, entry)) = state.entries.remove_entry(key) {
                let remaining = release(state.payload_bytes, stored_key.len());
                state.payload_bytes = release(remaining, entry.value.len());
                removed += 1;
            }
        }
        removed
    }

    /// Count every present argument in one snapshot, including duplicates.
    /// An empty argument list returns zero.
    pub async fn exists(&self, keys: &[Bytes]) -> usize {
        let state = self.state.lock().await;
        keys.iter()
            .filter(|key| state.entries.contains_key(*key))
            .count()
    }

    /// Return the exact number of live entries.
    pub async fn dbsize(&self) -> usize {
        self.state.lock().await.entries.len()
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
