use super::{Exclusive, Expiry, PrepareError};
use crate::persistence::{Effect, VersionedEffect};
use crate::storage::{Accounting, Bytes, Expiration, ShardState, StorageError};

impl Exclusive {
    /// Called in stream order on a fresh private store. Any failure discards
    /// the entire store, including any historical pressure reclamation.
    pub(crate) fn replay_record(
        &mut self,
        time: u64,
        effect: &Effect<'_>,
    ) -> Result<(), PrepareError> {
        self.store.clock.advance_floor(time);
        let prepared = match effect {
            Effect::Set { key, value } => match self.prepare_set(key, value) {
                Err(PrepareError::Storage(
                    StorageError::EntryLimitExceeded
                    | StorageError::PayloadLimitExceeded
                    | StorageError::MemoryLimitExceeded,
                )) => {
                    self.sweep(time);
                    self.prepare_set(key, value)?
                }
                other => other?,
            },
            Effect::Del(keys) => self.prepare_del(keys, Some(time))?,
            Effect::PexpireAt { key, deadline } => self.prepare_expire(
                key,
                Expiry::Historical {
                    deadline: *deadline,
                },
            )?,
        };
        // A missing, repeated or expired DEL argument reduces the effect.
        // An expired/missing renewal would only reclaim, never set a deadline.
        if prepared.time() != time || prepared.effect() != Some(effect) {
            return Err(PrepareError::InvalidHistory);
        }
        prepared.apply();
        Ok(())
    }

    pub(crate) fn replay_versioned_record(
        &mut self,
        time: u64,
        effect: &VersionedEffect<'_>,
    ) -> Result<(), PrepareError> {
        let (victims, key, value) = match effect {
            VersionedEffect::Legacy(Effect::Set { key, value }) => (&[][..], *key, *value),
            VersionedEffect::Legacy(effect) => return self.replay_record(time, effect),
            VersionedEffect::EvictSet {
                victims,
                key,
                value,
            } => {
                if victims.is_empty() {
                    return Err(PrepareError::InvalidHistory);
                }
                (victims.as_slice(), *key, *value)
            }
        };
        if time < self.floor() {
            return Err(PrepareError::InvalidHistory);
        }
        self.store.clock.advance_floor(time);
        let mut prepared = match self.prepare_composite(key, value, Some(victims)) {
            Err(PrepareError::Storage(
                StorageError::EntryLimitExceeded
                | StorageError::PayloadLimitExceeded
                | StorageError::MemoryLimitExceeded,
            )) => {
                self.sweep(time);
                self.prepare_composite(key, value, Some(victims))?
            }
            other => other?,
        };
        if prepared.time() != time || prepared.effect() != *effect {
            return Err(PrepareError::InvalidHistory);
        }
        prepared.apply();
        Ok(())
    }

    fn sweep(&mut self, time: u64) {
        for shard in &mut self.store.shards {
            let state = shard.state.get_mut();
            state.sweep(self.store.accounting.get_mut(), time, state.volatile);
        }
    }

    /// Only after a clean scan. Recompute charges and rebuild the rings
    /// from the surviving map entries with constant auxiliary space.
    pub(crate) fn finish_replay(&mut self, saved: u64) -> Result<(), PrepareError> {
        self.finish_replay_with_index(saved, self.store.policy.eviction)
    }

    pub(super) fn finish_replay_with_index(
        &mut self,
        saved: u64,
        build_index: bool,
    ) -> Result<(), PrepareError> {
        self.store.clock.advance_floor(saved);
        let now = self
            .store
            .clock
            .sample()
            .ok_or(PrepareError::Expire(super::ExpireError::ClockUnavailable))?;
        self.sweep(now);
        let mut total = Accounting::default();
        for i in 0..self.store.shards.len() {
            let mut shard = self.store.shards[i]
                .state
                .try_lock()
                .map_err(|_| PrepareError::Invariant)?;
            let mut local = Accounting::default();
            let mut count = 0usize;
            for (key, entry) in &shard.entries {
                if self.store.shard_index(key) != i || !entry.is_live(|| now) {
                    return Err(PrepareError::Invariant);
                }
                total = self
                    .store
                    .admit_set(total, local, None, key.len(), entry.value.len())?;
                local.entries = local
                    .entries
                    .checked_add(1)
                    .ok_or(PrepareError::Invariant)?;
                local.payload_bytes = local
                    .payload_bytes
                    .checked_add(key.len())
                    .and_then(|p| p.checked_add(entry.value.len()))
                    .ok_or(PrepareError::Invariant)?;
                if entry.expiration.is_some() {
                    count = count.checked_add(1).ok_or(PrepareError::Invariant)?;
                }
            }
            total.volatile = total
                .volatile
                .checked_add(count)
                .ok_or(PrepareError::Invariant)?;
            local.volatile = count;
            if shard.usage() != local || !shard.valid_ring(count) || !shard.valid_index() {
                return Err(PrepareError::Invariant);
            }
            shard.rebuild_ring()?;
            if build_index {
                shard.rebuild_index()?;
            }
            if !shard.valid_ring(count) || !shard.valid_index() {
                return Err(PrepareError::Invariant);
            }
        }
        let usage = self.store.accounting.get_mut();
        if *usage != total {
            return Err(PrepareError::Invariant);
        }
        *usage = total;
        Ok(())
    }
}

impl ShardState {
    fn rebuild_ring(&mut self) -> Result<(), PrepareError> {
        let mut first: Option<Bytes> = None;
        let mut last: Option<(&Bytes, &mut Expiration)> = None;
        let mut count = 0usize;
        for (key, entry) in &mut self.entries {
            let Some(links) = &mut entry.expiration else {
                continue;
            };
            if let Some((prev, tail)) = last {
                tail.next = key.clone();
                links.prev = prev.clone();
            } else {
                first = Some(key.clone());
            }
            last = Some((key, links));
            count = count.checked_add(1).ok_or(PrepareError::Invariant)?;
        }
        if let (Some(head), Some((key, tail))) = (&first, last) {
            tail.next = head.clone();
            let prev = key.clone();
            self.entries
                .get_mut(head)
                .and_then(|e| e.expiration.as_mut())
                .ok_or(PrepareError::Invariant)?
                .prev = prev;
        }
        self.cursor = first;
        self.volatile = count;
        Ok(())
    }

    fn valid_ring(&self, count: usize) -> bool {
        let Some(head) = &self.cursor else {
            return count == 0 && self.volatile == 0;
        };
        let links = |key: &Bytes| self.entries.get(key)?.expiration.as_ref();
        let mut key = head;
        for i in 0..count {
            let Some(member) = links(key) else {
                return false;
            };
            // A shorter cycle returns to head too early. Checking each
            // forward edge's inverse also rules out a non-cyclic prefix.
            if (i > 0 && key == head) || links(&member.next).is_none_or(|next| next.prev != *key) {
                return false;
            }
            key = &member.next;
        }
        count != 0 && count == self.volatile && key == head
    }
}
