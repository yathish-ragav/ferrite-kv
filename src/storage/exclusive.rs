//! One private store. No Store reference or mutex guard escapes the owner.
//! Exclusive access permits Mutex::get_mut throughout, so no acquisition,
//! guard or suspension is needed on either side of the append boundary.

use super::{
    Accounting, Bytes, ExpireError, MAX_SHARD_COUNT, PreparedSet, ShardCount, StorageError,
    StorageLimits, Store, expiration::deadline_at,
};
use crate::persistence::{CodecError, Effect, MAX_BULK, validate_del_bounds};

pub(crate) mod composite;
mod recovery;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) struct Exclusive {
    store: Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrepareError {
    Storage(StorageError),
    Expire(ExpireError),
    Format(CodecError),
    Invariant,
    InvalidHistory,
}

impl From<StorageError> for PrepareError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

pub(crate) enum Expiry {
    Seconds(i64),
    Historical { deadline: i64 },
}

impl From<i64> for Expiry {
    fn from(seconds: i64) -> Self {
        Self::Seconds(seconds)
    }
}

struct Target<'a> {
    index: usize,
    key: &'a [u8],
    // Local list length immediately after this edit, including earlier
    // splices in the same batch.
    volatile: usize,
}

enum Edit<'a> {
    Set(Target<'a>, PreparedSet),
    Delete(Vec<Target<'a>>),
    Link(Target<'a>, Bytes, i64),
    Renew(Target<'a>, i64),
}

/// A linear borrow of the owner plus stable request slices, never buckets.
/// May be discarded before append. Once accepted the owner owes apply()
/// even if the reply receiver disappears. Dropping it cannot undo a write.
#[must_use]
pub(crate) struct Prepared<'s, 'a> {
    store: &'s mut Store,
    edit: Edit<'a>,
    next: Accounting,
    effect: Option<Effect<'a>>,
    result: usize,
    expired: usize,
}

impl Prepared<'_, '_> {
    pub(crate) fn time(&self) -> u64 {
        self.store.clock.floor()
    }

    pub(crate) fn effect(&self) -> Option<&Effect<'_>> {
        self.effect.as_ref()
    }

    /// SET returns one installed version. DEL and EXPIRE return the
    /// decided count. No fallible work or new time observation remains.
    pub(crate) fn apply(self) -> usize {
        let shards = &mut self.store.shards;
        let mut current = *self.store.accounting.get_mut();
        match self.edit {
            Edit::Set(target, set) => {
                let shard = shards[target.index].state.get_mut();
                if let Some(links) = shard.install_set(target.key, set) {
                    shard.unlink(target.key, links, &mut current);
                }
                debug_assert_eq!(shard.volatile, target.volatile);
            }
            Edit::Delete(targets) => {
                // Use current links after each splice. Two neighbors can
                // alias and later targets may already have new neighbors.
                for target in targets {
                    let shard = shards[target.index].state.get_mut();
                    shard
                        .remove_resident(target.key, &mut current, |_| ())
                        .expect("prepared resident");
                    debug_assert_eq!(shard.volatile, target.volatile);
                }
            }
            Edit::Link(target, shared, deadline) => {
                let shard = shards[target.index].state.get_mut();
                shard.splice_in(shared, deadline);
                shard.volatile = target.volatile;
                shard.touch(target.key);
            }
            Edit::Renew(target, deadline) => {
                let shard = shards[target.index].state.get_mut();
                shard
                    .entries
                    .get_mut(target.key)
                    .and_then(|entry| entry.expiration.as_mut())
                    .expect("prepared renewal")
                    .deadline = deadline;
                shard.touch(target.key);
            }
        }
        #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
        assert!(
            !INTERRUPT_APPLICATION.replace(false),
            "injected application interruption"
        );
        *self.store.accounting.get_mut() = self.next;
        if let Some(m) = &self.store.metrics {
            m.accounting(self.next.entries, self.next.payload_bytes);
            m.add(
                crate::metrics::Field::ExpiredRemovedTotal,
                self.expired as u128,
            );
        }
        self.result
    }
}

fn subtract(total: usize, charge: usize) -> Result<usize, PrepareError> {
    total.checked_sub(charge).ok_or(PrepareError::Invariant)
}

impl Exclusive {
    pub(crate) fn new(
        limits: StorageLimits,
        shards: ShardCount,
        clock: impl super::Clock + 'static,
    ) -> Result<Self, StorageError> {
        Self::with_memory_limit(limits, shards, clock, None)
    }

    pub(crate) fn with_memory_limit(
        limits: StorageLimits,
        shards: ShardCount,
        clock: impl super::Clock + 'static,
        max_memory_bytes: Option<usize>,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            store: Store::with_metrics(
                limits,
                shards,
                clock,
                super::MemoryPolicy::noeviction(max_memory_bytes)?,
                true,
                None,
            )?,
        })
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) fn attach_metrics(&mut self, metrics: std::sync::Arc<crate::metrics::Metrics>) {
        let usage = *self.store.accounting.get_mut();
        metrics.accounting(usage.entries, usage.payload_bytes);
        self.store.metrics = Some(metrics);
    }

    pub(crate) fn totals(&mut self) -> (usize, usize, usize) {
        let usage = self.store.accounting.get_mut();
        (usage.entries, usage.payload_bytes, usage.volatile)
    }

    pub(crate) fn floor(&self) -> u64 {
        self.store.clock.floor()
    }

    pub(crate) fn prepare_set<'a>(
        &mut self,
        key: &'a [u8],
        value: &'a [u8],
    ) -> Result<Prepared<'_, 'a>, PrepareError> {
        let effect = Effect::Set { key, value };
        effect
            .validate(self.floor())
            .map_err(PrepareError::Format)?;
        let store = &mut self.store;
        let index = store.shard_index(key);
        let shard = store.shards[index].state.get_mut();
        let old = shard.entries.get(key);
        let old_len = old.map(|e| e.value.len());
        let unlink = usize::from(old.is_some_and(|e| e.expiration.is_some()));
        let volatile = subtract(shard.volatile, unlink)?;
        let current = *store.accounting.get_mut();
        let local = shard.usage();
        store.admit_set(current, local, old_len, key.len(), value.len())?;

        let prepared =
            store.shards[index]
                .state
                .get_mut()
                .prepare_set(key, value, old_len.is_none());
        let current = *store.accounting.get_mut();
        let mut next = store.admit_set(current, local, old_len, key.len(), value.len())?;
        next.volatile = subtract(next.volatile, unlink)?;
        let edit = Edit::Set(
            Target {
                index,
                key,
                volatile,
            },
            prepared?,
        );
        Ok(Prepared {
            store,
            edit,
            next,
            effect: Some(effect),
            result: 1,
            expired: 0,
        })
    }

    /// A fixed time is supplied for replay or a previously sampled EXPIRE.
    /// Foreground DEL samples lazily at most once across all targets.
    pub(crate) fn prepare_del<'a>(
        &mut self,
        keys: &[&'a [u8]],
        time: Option<u64>,
    ) -> Result<Prepared<'_, 'a>, PrepareError> {
        validate_del_bounds(keys).map_err(PrepareError::Format)?;
        let store = &mut self.store;
        let mut next = *store.accounting.get_mut();
        let mut remaining = [None; MAX_SHARD_COUNT];
        let mut targets = Vec::new();
        let mut live = Vec::new();
        #[cfg(test)]
        tests::reservation("targets")?;
        targets
            .try_reserve_exact(keys.len())
            .map_err(|_| StorageError::ReservationFailed)?;
        #[cfg(test)]
        tests::reservation("effect")?;
        live.try_reserve_exact(keys.len())
            .map_err(|_| StorageError::ReservationFailed)?;
        if time.is_some_and(|t| t != store.clock.floor()) {
            return Err(PrepareError::InvalidHistory);
        }
        let mut now = time;
        for (i, &key) in keys.iter().enumerate() {
            if keys[..i].contains(&key) {
                continue;
            }
            let index = store.shard_index(key);
            let shard = store.shards[index].state.get_mut();
            let Some(entry) = shard.entries.get(key) else {
                continue;
            };
            if entry.is_live(|| *now.get_or_insert_with(|| store.clock.now_or_floor())) {
                live.push(key);
            }
            let unlink = usize::from(entry.expiration.is_some());
            let volatile = subtract(remaining[index].unwrap_or(shard.volatile), unlink)?;
            remaining[index] = Some(volatile);
            next.entries = subtract(next.entries, 1)?;
            next.payload_bytes =
                subtract(subtract(next.payload_bytes, key.len())?, entry.value.len())?;
            next.volatile = subtract(next.volatile, unlink)?;
            targets.push(Target {
                index,
                key,
                volatile,
            });
        }
        let result = live.len();
        let expired = targets.len() - result;
        let effect = (result != 0).then_some(Effect::Del(live));
        if let Some(effect) = &effect {
            effect
                .validate(store.clock.floor())
                .map_err(PrepareError::Format)?;
        }
        Ok(Prepared {
            store,
            next,
            edit: Edit::Delete(targets),
            effect,
            result,
            expired,
        })
    }

    pub(crate) fn prepare_expire<'a>(
        &mut self,
        key: &'a [u8],
        expiry: impl Into<Expiry>,
    ) -> Result<Prepared<'_, 'a>, PrepareError> {
        if key.len() > MAX_BULK {
            return Err(PrepareError::Format(CodecError::Length));
        }
        let (now, deadline) = match expiry.into() {
            Expiry::Seconds(seconds) if seconds <= 0 => return self.prepare_del(&[key], None),
            Expiry::Seconds(seconds) => {
                let duration = seconds
                    .checked_mul(1000)
                    .ok_or(PrepareError::Expire(ExpireError::OutOfRange))?;
                let time = self
                    .store
                    .clock
                    .sample()
                    .ok_or(PrepareError::Expire(ExpireError::ClockUnavailable))?;
                (
                    time,
                    deadline_at(time, duration).map_err(PrepareError::Expire)?,
                )
            }
            Expiry::Historical { deadline } => (self.floor(), deadline),
        };
        let effect = Effect::PexpireAt { key, deadline };
        effect.validate(now).map_err(PrepareError::Format)?;
        let index = self.store.shard_index(key);
        let shard = self.store.shards[index].state.get_mut();
        let Some((stored, entry)) = shard
            .entries
            .get_key_value(key)
            .filter(|(_, e)| e.is_live(|| now))
        else {
            return self.prepare_del(&[key], Some(now));
        };
        let mut next = *self.store.accounting.get_mut();
        let mut target = Target {
            index,
            key,
            volatile: shard.volatile,
        };
        let edit = if entry.expiration.is_some() {
            Edit::Renew(target, deadline)
        } else {
            next.volatile = next
                .volatile
                .checked_add(1)
                .filter(|&v| v <= next.entries)
                .ok_or(PrepareError::Invariant)?;
            target.volatile = shard
                .volatile
                .checked_add(1)
                .filter(|&v| v <= shard.entries.len())
                .ok_or(PrepareError::Invariant)?;
            // bytes 1.12 can allocate on the first clone of a Vec-backed key.
            // Every existing ring handle has already undergone this promotion.
            #[cfg(test)]
            tests::reservation("link")?;
            Edit::Link(target, stored.clone(), deadline)
        };
        Ok(Prepared {
            store: &mut self.store,
            next,
            edit,
            effect: Some(effect),
            result: 1,
            expired: 0,
        })
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
thread_local! {
    pub(crate) static INTERRUPT_APPLICATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl Exclusive {
    pub(crate) fn take_clock_failure(&self) -> bool {
        self.store
            .clock
            .failed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn get(&mut self, key: &[u8]) -> Option<Bytes> {
        let index = self.store.shard_index(key);
        self.store.shards[index]
            .state
            .get_mut()
            .get_live(key, || self.store.clock.now_or_floor())
    }

    pub(crate) fn ttl(&mut self, key: &[u8]) -> super::Ttl {
        let index = self.store.shard_index(key);
        self.store.shards[index]
            .state
            .get_mut()
            .ttl_live(key, || self.store.clock.now_or_floor())
    }

    pub(crate) fn exists(&mut self, keys: &[&[u8]]) -> usize {
        let mut count = 0;
        let mut time = None;
        for &key in keys {
            let index = self.store.shard_index(key);
            if self.store.shards[index]
                .state
                .get_mut()
                .exists_live(key, || {
                    *time.get_or_insert_with(|| self.store.clock.now_or_floor())
                })
            {
                count += 1;
            }
        }
        count
    }

    pub(crate) fn dbsize(&mut self) -> usize {
        let usage = self.store.accounting.get_mut();
        if usage.volatile == 0 {
            return usage.entries;
        }
        let now = self.store.clock.now_or_floor();
        self.store
            .shards
            .iter_mut()
            .try_fold(0usize, |total, s| {
                total.checked_add(s.state.get_mut().live_count(now))
            })
            .expect("live count bounded by resident ceiling")
    }

    /// Publish the clock after each visited shard, before another visit
    /// or foreground turn can use the released capacity.
    pub(crate) fn maintain<E>(
        &mut self,
        cursor: &mut usize,
        mut publish: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<usize, E> {
        use super::maintenance::{CANDIDATES_PER_SHARD, SHARDS_PER_CYCLE};
        let mut removed = 0;
        let mut inspected = 0;
        let count = self.store.shards.len();
        for _ in 0..count.min(SHARDS_PER_CYCLE) {
            let state = self.store.shards[*cursor].state.get_mut();
            *cursor = (*cursor + 1) % count;
            if state.volatile == 0 {
                continue;
            }
            let Some(now) = self.store.clock.sample() else {
                continue;
            };
            let usage = self.store.accounting.get_mut();
            let (visited, reclaimed) = state.sweep(usage, now, CANDIDATES_PER_SHARD);
            inspected += visited;
            removed += reclaimed;
            publish(now)?;
            if let Some(m) = &self.store.metrics {
                m.accounting(usage.entries, usage.payload_bytes);
                m.add(
                    crate::metrics::Field::ExpiredRemovedTotal,
                    reclaimed as u128,
                );
            }
        }
        if let Some(m) = &self.store.metrics {
            m.maintenance(inspected, removed);
        }
        Ok(removed)
    }
}
