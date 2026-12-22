//! Bounded, binary-safe storage independent of command parsing and transport.

use crate::metrics::{Field, Metrics, Phase};
use std::cell::LazyCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::{Mutex, MutexGuard};

mod clock;
mod eviction;
pub(crate) mod exclusive;
mod expiration;
mod maintenance;
mod memory;
mod resident_index;
mod sampling;
#[cfg(test)]
pub(crate) mod tests;

use clock::StoreClock;
pub(crate) use clock::{Clock, SystemClock};
use expiration::Expiration;
pub use expiration::{ExpireError, Ttl};
pub use maintenance::{ExpirationMaintenance, MaintenanceStats};
use memory::MemoryBudget;
use resident_index::{ResidentIndex, Stamp};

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

/// Inclusive limits on residents and their payloads, including unreclaimed expirations.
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

/// Immutable, validated memory settings shared by both storage backends.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MemoryPolicy {
    budget: Option<MemoryBudget>,
    eviction: bool,
}

impl MemoryPolicy {
    pub(crate) fn evicts(self) -> bool {
        self.eviction
    }

    pub fn noeviction(ceiling: Option<usize>) -> Result<Self, StorageError> {
        Ok(Self {
            budget: ceiling.map(MemoryBudget::new).transpose()?,
            eviction: false,
        })
    }

    pub fn sampled_lru(ceiling: usize) -> Result<Self, StorageError> {
        Ok(Self {
            budget: Some(MemoryBudget::new(ceiling)?),
            eviction: true,
        })
    }
}

/// Construction and admission failures contain no caller-supplied data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    InvalidLimits,
    EntryLimitExceeded,
    PayloadLimitExceeded,
    MemoryLimitExceeded,
    EvictionRecordLimitExceeded,
    ReservationFailed,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidLimits => "storage limits must be greater than zero",
            Self::EntryLimitExceeded => "storage entry limit exceeded",
            Self::PayloadLimitExceeded => "storage payload limit exceeded",
            Self::MemoryLimitExceeded => "storage memory limit exceeded",
            Self::EvictionRecordLimitExceeded => "storage eviction record limit exceeded",
            Self::ReservationFailed => "storage reservation failed",
        })
    }
}

impl std::error::Error for StorageError {}

struct Entry {
    value: Bytes,
    expiration: Option<Expiration>,
    slot: Option<usize>,
    stamp: Stamp,
}

#[derive(Default)]
struct ShardState {
    entries: HashMap<Bytes, Entry>,
    cursor: Option<Bytes>,
    volatile: usize,
    residents: usize,
    payload_bytes: usize,
    index: Option<ResidentIndex>,
}

struct Shard {
    state: Mutex<ShardState>,
}

type ShardGuards<'a> = [Option<MutexGuard<'a, ShardState>>; MAX_SHARD_COUNT];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Accounting {
    entries: usize,
    // Sum of key.len() + entry.value.len() over all committed entries.
    payload_bytes: usize,
    // Includes expired residents until physical removal or replacement.
    volatile: usize,
}

enum PreparedSet {
    Insert {
        key: Bytes,
        value: Bytes,
        index_key: Option<Bytes>,
    },
    Overwrite(Bytes),
}

impl ShardState {
    fn usage(&self) -> Accounting {
        Accounting {
            entries: self.residents,
            payload_bytes: self.payload_bytes,
            volatile: self.volatile,
        }
    }

    /// Insertion capacity and independent payloads must already be prepared.
    fn install_set(&mut self, key: &[u8], prepared: PreparedSet) -> Option<Expiration> {
        let links = match prepared {
            PreparedSet::Insert {
                key,
                value,
                index_key,
            } => {
                self.residents = self
                    .residents
                    .checked_add(1)
                    .expect("admitted local resident");
                self.payload_bytes = self
                    .payload_bytes
                    .checked_add(key.len())
                    .and_then(|p| p.checked_add(value.len()))
                    .expect("admitted local payload");
                let slot = index_key.map(|handle| {
                    let index = self.index.as_mut().expect("prepared index");
                    let slot = index.keys.len();
                    index.keys.push(handle);
                    slot
                });
                self.entries.insert(
                    key,
                    Entry {
                        value,
                        expiration: None,
                        slot,
                        stamp: Stamp::default(),
                    },
                );
                None
            }
            PreparedSet::Overwrite(value) => {
                let entry = self
                    .entries
                    .get_mut(key)
                    .expect("shard retained through SET");
                self.payload_bytes = release(self.payload_bytes, entry.value.len())
                    .checked_add(value.len())
                    .expect("admitted local payload");
                entry.value = value;
                entry.expiration.take()
            }
        };
        self.touch(key);
        links
    }

    fn prepare_set(
        &mut self,
        key: &[u8],
        value: &[u8],
        insert: bool,
    ) -> Result<PreparedSet, StorageError> {
        if insert {
            #[cfg(test)]
            exclusive::tests::reservation("bucket")?;
            self.entries
                .try_reserve(1)
                .map_err(|_| StorageError::ReservationFailed)?;
            if let Some(index) = &mut self.index {
                #[cfg(test)]
                exclusive::tests::reservation("index")?;
                index
                    .keys
                    .try_reserve(1)
                    .map_err(|_| StorageError::ReservationFailed)?;
            }
            #[cfg(test)]
            exclusive::tests::reservation("key")?;
            let key = copy_payload(key)?;
            let index_key = if self.index.is_some() {
                #[cfg(test)]
                exclusive::tests::reservation("index_handle")?;
                Some(key.clone())
            } else {
                None
            };
            #[cfg(test)]
            exclusive::tests::reservation("value")?;
            Ok(PreparedSet::Insert {
                key,
                value: copy_payload(value)?,
                index_key,
            })
        } else {
            #[cfg(test)]
            exclusive::tests::reservation("value")?;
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
    clock: StoreClock,
    limits: StorageLimits,
    policy: MemoryPolicy,
    routing: RandomState,
    shards: Vec<Shard>,
    accounting: Mutex<Accounting>,
    pub(crate) metrics: Option<Arc<Metrics>>,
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
        Self::with_clock(limits, shard_count, SystemClock)
    }

    fn with_clock(
        limits: StorageLimits,
        shard_count: ShardCount,
        clock: impl Clock + 'static,
    ) -> Result<Self, StorageError> {
        Self::with_clock_and_memory(limits, shard_count, clock, None)
    }

    /// Construct a noeviction store with an optional nominal resident byte ceiling.
    pub fn with_memory_limit(
        limits: StorageLimits,
        shard_count: ShardCount,
        max_memory_bytes: Option<usize>,
    ) -> Result<Self, StorageError> {
        Self::with_clock_and_memory(limits, shard_count, SystemClock, max_memory_bytes)
    }

    fn with_clock_and_memory(
        limits: StorageLimits,
        shard_count: ShardCount,
        clock: impl Clock + 'static,
        max_memory_bytes: Option<usize>,
    ) -> Result<Self, StorageError> {
        Self::with_clock_and_policy(
            limits,
            shard_count,
            clock,
            MemoryPolicy::noeviction(max_memory_bytes)?,
            true,
        )
    }

    pub fn with_memory_policy(
        limits: StorageLimits,
        shard_count: ShardCount,
        policy: MemoryPolicy,
    ) -> Result<Self, StorageError> {
        Self::with_clock_and_policy(limits, shard_count, SystemClock, policy, true)
    }

    fn with_clock_and_policy(
        limits: StorageLimits,
        shard_count: ShardCount,
        clock: impl Clock + 'static,
        policy: MemoryPolicy,
        enable_index: bool,
    ) -> Result<Self, StorageError> {
        limits.validate()?;
        Self::with_metrics(
            limits,
            shard_count,
            clock,
            policy,
            enable_index,
            Some(Arc::new(Metrics::memory())),
        )
    }

    fn with_metrics(
        limits: StorageLimits,
        shard_count: ShardCount,
        clock: impl Clock + 'static,
        policy: MemoryPolicy,
        enable_index: bool,
        metrics: Option<Arc<Metrics>>,
    ) -> Result<Self, StorageError> {
        limits.validate()?;
        let mut shards = Vec::new();
        shards
            .try_reserve_exact(shard_count.get())
            .map_err(|_| StorageError::ReservationFailed)?;
        shards.resize_with(shard_count.get(), || Shard {
            state: Mutex::new(ShardState {
                index: (enable_index && policy.eviction).then(ResidentIndex::default),
                ..ShardState::default()
            }),
        });
        Ok(Self {
            clock: StoreClock::new(clock),
            limits,
            policy,
            routing: RandomState::new(),
            shards,
            accounting: Mutex::new(Accounting::default()),
            metrics,
        })
    }

    /// Publish an executable supervision failure, including maintenance failure.
    #[doc(hidden)]
    pub fn reliability_failed(&self) {
        if let Some(m) = &self.metrics {
            m.phase(Field::Phase, Phase::Failed);
        }
    }
    /// Record a consumed expiration-clock warning at the executable reporting boundary.
    #[doc(hidden)]
    pub fn reliability_clock_report(&self) {
        if let Some(m) = &self.metrics {
            m.inc(Field::ClockFailureReportsTotal);
        }
    }
    /// Publish healthy executable shutdown after its supervisor has completed.
    #[doc(hidden)]
    pub fn reliability_stopped(&self) {
        if let Some(m) = &self.metrics {
            m.phase(Field::Phase, Phase::Stopped);
        }
    }

    fn publish_accounting(&self, usage: Accounting) {
        if let Some(m) = &self.metrics {
            m.accounting(usage.entries, usage.payload_bytes);
        }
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

    /// Clone an immutable snapshot only for a logically live value.
    pub async fn get(&self, key: &[u8]) -> Option<Bytes> {
        let mut state = self.shards[self.shard_index(key)].state.lock().await;
        state.get_live(key, || self.clock.now_or_floor())
    }

    /// Copy only the visible bytes of a new key and each accepted value.
    /// Both checks use physical residency. Only success clears the deadline.
    pub async fn set(&self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        self.validate_live_set(key, value)
            .inspect_err(|error| self.record_storage_rejection(*error))?;
        let mut shard = self.shards[self.shard_index(key)].state.lock().await;
        let old_len = shard.entries.get(key).map(|entry| entry.value.len());
        {
            let current = self.accounting.lock().await;
            self.plan_set(&shard, *current, key, value.len())
                .inspect_err(|error| self.record_storage_rejection(*error))?;
        }

        // Keep the key stable while allowing other shards to commit during
        // map growth and copying. No capacity was reserved by the first check.
        let prepared = shard.prepare_set(key, value, old_len.is_none());
        let mut current = self.accounting.lock().await;
        self.commit_set(
            &mut shard,
            &mut current,
            key,
            old_len,
            value.len(),
            prepared,
        )
        .inspect_err(|error| self.record_storage_rejection(*error))
    }

    fn record_storage_rejection(&self, error: StorageError) {
        if let Some(m) = &self.metrics {
            m.storage_rejection(error);
        }
    }

    fn commit_set(
        &self,
        shard: &mut ShardState,
        current: &mut Accounting,
        key: &[u8],
        old_len: Option<usize>,
        value_len: usize,
        prepared: Result<PreparedSet, StorageError>,
    ) -> Result<(), StorageError> {
        debug_assert_eq!(
            old_len,
            shard.entries.get(key).map(|entry| entry.value.len())
        );
        let plan = self.plan_set(shard, *current, key, value_len)?;
        // Admission and effect sizing take precedence over reservation failure.
        let prepared = prepared?;
        let (live, expired) = plan.apply_local(shard, current, key, prepared);
        if let Some(m) = &self.metrics {
            m.add(Field::EvictedLiveTotal, live as u128);
            m.add(Field::ExpiredRemovedTotal, expired as u128);
        }
        self.publish_accounting(*current);
        Ok(())
    }

    fn admit_set(
        &self,
        mut usage: Accounting,
        local: Accounting,
        old_len: Option<usize>,
        key_len: usize,
        value_len: usize,
    ) -> Result<Accounting, StorageError> {
        let before = usage;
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
        if let Some(budget) = self.policy.budget {
            let other = before
                .charge()
                .checked_sub(local.charge())
                .expect("local charge included in global total");
            let projected = usage
                .charge()
                .checked_sub(other)
                .expect("SET preserves other shard charges");
            if projected > budget.effective(before, local) {
                return Err(StorageError::MemoryLimitExceeded);
            }
        }
        Ok(usage)
    }

    fn admit_bytes(&self, used: usize, additional: usize) -> Result<usize, StorageError> {
        used.checked_add(additional)
            .filter(|&next| next <= self.limits.max_payload_bytes)
            .ok_or(StorageError::PayloadLimitExceeded)
    }

    /// Atomically reclaim residents, counting each live removal once.
    /// Missing keys and an empty argument list contribute zero.
    pub async fn del(&self, keys: &[Bytes]) -> usize {
        if keys.is_empty() {
            return 0;
        }
        let mut guards = self.lock_shards(self.shard_mask(keys)).await;
        let mut current = self.accounting.lock().await;
        let mut next = *current;
        // All shards and accounting stay locked. Even if earlier permanent
        // keys are removed first, nothing is visible until publication.
        let now = LazyCell::new(|| self.clock.now_or_floor());
        let mut removed = 0;
        let mut expired = 0;
        for key in keys {
            let shard = guards[self.shard_index(key)]
                .as_mut()
                .expect("shard in DEL mask");
            match shard.remove_resident(key, &mut next, |entry| entry.is_live(|| *now)) {
                Some(true) => removed += 1,
                Some(false) => expired += 1,
                None => {}
            }
        }
        *current = next;
        if let Some(m) = &self.metrics {
            m.add(Field::ExpiredRemovedTotal, expired);
        }
        self.publish_accounting(next);
        removed
    }

    /// Count every live argument in one snapshot, including duplicates.
    /// An empty argument list returns zero.
    pub async fn exists(&self, keys: &[Bytes]) -> usize {
        if keys.is_empty() {
            return 0;
        }
        let mut guards = self.lock_shards(self.shard_mask(keys)).await;
        let now = LazyCell::new(|| self.clock.now_or_floor());
        keys.iter()
            .filter(|key| {
                let shard = guards[self.shard_index(key)]
                    .as_mut()
                    .expect("shard in EXISTS mask");
                shard.exists_live(key, || *now)
            })
            .count()
    }

    /// Exact live size. With volatile residents this locks every shard
    /// and follows every volatile link, potentially delaying other clients.
    pub async fn dbsize(&self) -> usize {
        {
            let usage = self.accounting.lock().await;
            if usage.volatile == 0 {
                return usage.entries;
            }
        }
        // Discard the preliminary totals before acquiring any shard.
        let mask = u64::MAX >> (MAX_SHARD_COUNT - self.shards.len());
        let guards = self.lock_shards(mask).await;
        let now = self.clock.now_or_floor();
        guards
            .iter()
            .flatten()
            .try_fold(0usize, |total, shard| {
                total.checked_add(shard.live_count(now))
            })
            .expect("live count bounded by resident ceiling")
    }
}

// Release only lengths taken from a charged resident under the lock.
fn release(used: usize, charged: usize) -> usize {
    used.checked_sub(charged)
        .expect("resident payload must be included in storage accounting")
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
