//! Provisional local admission. A plan owns bounded handles to normalized keys;
//! it never edits the resident index, recency or committed sampler.
use super::{
    Accounting, Bytes, Entry, PreparedSet, ShardState, StorageError, Store,
    memory::RESIDENT_ALLOWANCE,
    sampling::{Slots, draw_round},
};
use crate::persistence::{CodecError, set_payload_size};

pub(super) const MAX_REMOVALS: usize = 16;

pub(super) struct Victim {
    pub(super) key: Bytes,
    pub(super) live: bool,
    pub(super) shard: usize,
}

pub(super) struct Plan {
    pub(super) victims: [Option<Victim>; MAX_REMOVALS],
    pub(super) next: Accounting,
    pub(super) nonce: Option<u64>,
    pub(super) time: Option<u64>,
    pub(super) target_expired: bool,
}

impl Plan {
    pub(super) fn new(next: Accounting, time: Option<u64>) -> Self {
        Self {
            victims: std::array::from_fn(|_| None),
            next,
            nonce: None,
            time,
            target_expired: false,
        }
    }

    pub(super) fn live_keys<'a>(&'a self, scratch: &mut [&'a [u8]; MAX_REMOVALS]) -> usize {
        let mut count = 0;
        for victim in self.victims.iter().flatten().filter(|v| v.live) {
            scratch[count] = &victim.key;
            count += 1;
        }
        count
    }

    pub(super) fn apply_local(
        self,
        shard: &mut ShardState,
        current: &mut Accounting,
        key: &[u8],
        set: PreparedSet,
    ) -> (usize, usize) {
        let mut live = 0;
        let mut expired = usize::from(self.target_expired);
        for victim in self.victims.iter().flatten() {
            shard
                .remove_resident(&victim.key, current, |_| ())
                .expect("planned resident");
            if victim.live {
                live += 1;
            } else {
                expired += 1;
            }
        }
        self.install_target(shard, current, key, set);
        (live, expired)
    }

    pub(super) fn install_target(
        self,
        shard: &mut ShardState,
        current: &mut Accounting,
        key: &[u8],
        set: PreparedSet,
    ) {
        let mut next = self.next;
        if let Some(links) = shard.install_set(key, set) {
            shard.unlink(key, links, &mut next);
        }
        if let Some(nonce) = self.nonce {
            shard.index.as_mut().expect("sampling index").sampler.nonce = nonce;
        }
        *current = next;
    }
}

/// Provisional projections can exceed usize before victim releases. On supported
/// targets even sums of several usize values fit u128.
pub(super) struct Projection {
    entries: u128,
    payload: u128,
    volatile: usize,
}

impl Projection {
    pub(super) fn set(
        current: Accounting,
        old: Option<&Entry>,
        key_len: usize,
        value_len: usize,
    ) -> Self {
        let mut projected = Self {
            entries: current.entries as u128,
            payload: current.payload_bytes as u128,
            volatile: current.volatile,
        };
        if let Some(old) = old {
            projected.payload = projected
                .payload
                .checked_sub(old.value.len() as u128)
                .expect("charged target");
        } else {
            projected.entries = projected.entries.checked_add(1).expect("wide count");
            projected.payload = projected
                .payload
                .checked_add(key_len as u128)
                .expect("wide payload");
        }
        projected.payload = projected
            .payload
            .checked_add(value_len as u128)
            .expect("wide payload");
        projected
    }

    pub(super) fn remove(&mut self, key_len: usize, entry: &Entry) {
        self.entries = self.entries.checked_sub(1).expect("charged victim");
        self.payload = self
            .payload
            .checked_sub(
                (key_len as u128)
                    .checked_add(entry.value.len() as u128)
                    .expect("wide victim payload"),
            )
            .expect("charged victim");
        self.volatile = self
            .volatile
            .checked_sub(usize::from(entry.expiration.is_some()))
            .expect("charged volatile victim");
    }

    pub(super) fn admit(&self, store: &Store) -> Result<Accounting, StorageError> {
        if self.entries > store.limits.max_entries as u128 {
            return Err(StorageError::EntryLimitExceeded);
        }
        if self.payload > store.limits.max_payload_bytes as u128 {
            return Err(StorageError::PayloadLimitExceeded);
        }
        let charge = self
            .entries
            .checked_mul(RESIDENT_ALLOWANCE)
            .and_then(|r| r.checked_add(self.payload))
            .expect("wide charge");
        if store
            .policy
            .budget
            .is_some_and(|budget| !budget.allows(charge))
        {
            return Err(StorageError::MemoryLimitExceeded);
        }
        Ok(Accounting {
            entries: usize::try_from(self.entries).expect("admitted resident count"),
            payload_bytes: usize::try_from(self.payload).expect("admitted payload"),
            volatile: self.volatile,
        })
    }
}

fn check_effect_size(victims: &[&[u8]], key: &[u8], value_len: usize) -> Result<(), StorageError> {
    match set_payload_size(victims, key, value_len) {
        Ok(_) => Ok(()),
        Err(CodecError::Length) => Err(StorageError::EvictionRecordLimitExceeded),
        Err(error) => panic!("invalid planned SET effect: {error}"),
    }
}

impl Store {
    pub(super) fn validate_live_set(&self, key: &[u8], value: &[u8]) -> Result<(), StorageError> {
        if self.policy.eviction {
            check_effect_size(&[], key, value.len())?;
            Projection::set(Accounting::default(), None, key.len(), value.len()).admit(self)?;
        }
        Ok(())
    }

    pub(super) fn plan_set(
        &self,
        shard: &ShardState,
        current: Accounting,
        key: &[u8],
        value_len: usize,
    ) -> Result<Plan, StorageError> {
        let old = shard.entries.get(key);
        if !self.policy.eviction {
            return self
                .admit_set(
                    current,
                    shard.usage(),
                    old.map(|e| e.value.len()),
                    key.len(),
                    value_len,
                )
                .map(|next| Plan::new(next, None));
        }
        let index = shard.index.as_ref().expect("enabled sampling index");
        let mut nonce = index.sampler.nonce;
        self.plan_with_draw(shard, current, key, value_len, || {
            index.sampler.draw(&mut nonce)
        })
        .map(|mut plan| {
            plan.nonce = (nonce != index.sampler.nonce).then_some(nonce);
            plan
        })
    }

    fn plan_with_draw(
        &self,
        shard: &ShardState,
        current: Accounting,
        key: &[u8],
        value_len: usize,
        mut draw: impl FnMut() -> u64,
    ) -> Result<Plan, StorageError> {
        let old = shard.entries.get(key);
        let mut projected = Projection::set(current, old, key.len(), value_len);
        let mut admission = projected.admit(self);
        let mut plan = Plan::new(current, None);
        if let Ok(next) = admission {
            plan.next = next;
            return Ok(plan);
        }
        let index = shard.index.as_ref().expect("enabled sampling index");
        let mut available = Slots::new(index.keys.len());
        if let Some(target) = old {
            available.exclude(target.slot.expect("indexed target"));
        }
        let mut now = None;
        for victim in &mut plan.victims {
            let mut best = None;
            for candidate in draw_round(&available, &mut draw).into_iter().flatten() {
                let key = &index.keys[candidate.slot];
                let entry = &shard.entries[key];
                let live = entry.is_live(|| *now.get_or_insert_with(|| self.clock.now_or_floor()));
                let rank = (live, entry.stamp, key.as_ref());
                if best
                    .as_ref()
                    .is_none_or(|(previous, _, _, _)| rank < *previous)
                {
                    best = Some((rank, candidate, key, entry));
                }
            }
            let Some(((live, _, _), winner, key, entry)) = best else {
                break;
            };
            available.exclude(winner.position);
            projected.remove(key.len(), entry);
            *victim = Some(Victim {
                key: key.clone(),
                live,
                shard: self.shard_index(key),
            });
            admission = projected.admit(self);
            if admission.is_ok() {
                break;
            }
        }
        plan.next = admission?;
        plan.time = now;
        // The pressure decision already sampled time for a volatile candidate.
        // Classify replacement at that same time without another sample or lookup.
        plan.target_expired =
            now.is_some_and(|time| old.is_some_and(|entry| !entry.is_live(|| time)));
        let mut keys = [&[][..]; MAX_REMOVALS];
        let count = plan.live_keys(&mut keys);
        check_effect_size(&keys[..count], key, value_len)?;
        Ok(plan)
    }
}
