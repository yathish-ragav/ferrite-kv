//! Private, single-use SET preparation. Historical victims may now route to
//! different shards. Live planning uses exactly the shared local algorithm.
use super::{Exclusive, PrepareError};
use crate::{
    persistence::{Effect, VersionedEffect, set_payload_size},
    storage::{
        Bytes, MemoryPolicy, PreparedSet, ShardCount, StorageError, StorageLimits, Store,
        eviction::{MAX_REMOVALS, Plan, Projection, Victim},
    },
};

#[must_use]
pub(crate) struct PreparedComposite<'s, 'a> {
    store: &'s mut Store,
    key: &'a [u8],
    value: &'a [u8],
    index: usize,
    time: u64,
    plan: Plan,
    set: PreparedSet,
    effect_keys: Option<Vec<&'a [u8]>>,
}

impl PreparedComposite<'_, '_> {
    pub(crate) fn time(&self) -> u64 {
        self.time
    }

    /// Borrow the canonical effect once. Reference-list storage was reserved
    /// during preparation, and shortening the empty vector's lifetime lets
    /// it borrow the owned victim handles without a self-reference.
    pub(crate) fn effect(&mut self) -> VersionedEffect<'_> {
        let mut victims = self.effect_keys.take().expect("effect taken once");
        let mut keys = [&[][..]; MAX_REMOVALS];
        let count = self.plan.live_keys(&mut keys);
        if count == 0 {
            return VersionedEffect::Legacy(Effect::Set {
                key: self.key,
                value: self.value,
            });
        }
        victims.extend_from_slice(&keys[..count]);
        VersionedEffect::EvictSet {
            victims,
            key: self.key,
            value: self.value,
        }
    }

    pub(crate) fn apply(self) {
        let current = self.store.accounting.get_mut();
        let mut live = 0;
        let mut expired = usize::from(self.plan.target_expired);
        for victim in self.plan.victims.iter().flatten() {
            self.store.shards[victim.shard]
                .state
                .get_mut()
                .remove_resident(&victim.key, current, |_| ())
                .expect("prepared victim");
            if victim.live {
                live += 1;
            } else {
                expired += 1;
            }
        }
        #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
        crate::persistence::owner::composite_victims_removed();
        #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
        assert!(
            !super::INTERRUPT_APPLICATION.replace(false),
            "injected application interruption"
        );
        let target = self.store.shards[self.index].state.get_mut();
        self.plan
            .install_target(target, current, self.key, self.set);
        if let Some(m) = &self.store.metrics {
            m.accounting(current.entries, current.payload_bytes);
            m.add(crate::metrics::Field::EvictedLiveTotal, live);
            m.add(crate::metrics::Field::ExpiredRemovedTotal, expired as u128);
        }
    }
}

impl Exclusive {
    pub(crate) fn with_memory_policy(
        limits: StorageLimits,
        shards: ShardCount,
        clock: impl super::super::Clock + 'static,
        policy: MemoryPolicy,
        historical: bool,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            store: Store::with_metrics(limits, shards, clock, policy, !historical, None)?,
        })
    }

    /// None selects live planning. Some selects explicit history (including an
    /// empty list for an ordinary historical SET), independent of live policy.
    pub(crate) fn prepare_composite<'a>(
        &mut self,
        key: &'a [u8],
        value: &'a [u8],
        historical: Option<&[&[u8]]>,
    ) -> Result<PreparedComposite<'_, 'a>, PrepareError> {
        if let Some(victims) = historical {
            set_payload_size(victims, key, value.len()).map_err(PrepareError::Format)?;
        } else {
            self.store.validate_live_set(key, value)?;
            Effect::Set { key, value }
                .validate(self.floor())
                .map_err(PrepareError::Format)?;
        }
        let store = &mut self.store;
        let index = store.shard_index(key);
        let plan = |store: &mut Store, prepare_handles| -> Result<Plan, PrepareError> {
            match historical {
                Some(victims) => {
                    Self::historical_plan(store, key, value.len(), victims, prepare_handles)
                }
                None => {
                    let current = *store.accounting.get_mut();
                    let shard = store.shards[index]
                        .state
                        .try_lock()
                        .map_err(|_| PrepareError::Invariant)?;
                    Ok(store.plan_set(&shard, current, key, value.len())?)
                }
            }
        };
        plan(store, false)?;
        let shard = store.shards[index].state.get_mut();
        let insert = !shard.entries.contains_key(key);
        let set = shard.prepare_set(key, value, insert);
        let plan = plan(store, true)?;
        let set = set?;
        let live = plan
            .victims
            .iter()
            .flatten()
            .filter(|victim| victim.live)
            .count();
        let mut effect_keys = Vec::new();
        if live != 0 {
            #[cfg(test)]
            super::tests::reservation("victim_effect")?;
            effect_keys
                .try_reserve_exact(live)
                .map_err(|_| StorageError::ReservationFailed)?;
        }
        let time = plan.time.unwrap_or_else(|| store.clock.floor());
        Ok(PreparedComposite {
            store,
            key,
            value,
            index,
            time,
            plan,
            set,
            effect_keys: Some(effect_keys),
        })
    }

    fn historical_plan(
        store: &mut Store,
        key: &[u8],
        value_len: usize,
        victims: &[&[u8]],
        prepare_handles: bool,
    ) -> Result<Plan, PrepareError> {
        let time = store.clock.floor();
        let current = *store.accounting.get_mut();
        let index = store.shard_index(key);
        let old = store.shards[index].state.get_mut().entries.get(key);
        let mut projected = Projection::set(current, old, key.len(), value_len);
        // Validate every victim before considering capacity or copying handles.
        for &victim in victims {
            let shard = store.shard_index(victim);
            let entry = store.shards[shard]
                .state
                .get_mut()
                .entries
                .get(victim)
                .filter(|entry| entry.is_live(|| time))
                .ok_or(PrepareError::InvalidHistory)?;
            projected.remove(victim.len(), entry);
        }
        let next = projected.admit(store)?;
        let mut plan = Plan::new(next, Some(time));
        if !prepare_handles {
            return Ok(plan);
        }
        for (slot, &victim) in plan.victims.iter_mut().zip(victims) {
            let shard = store.shard_index(victim);
            // Historical permanent keys may not yet have shared backing. Own
            // the handle before apply, even when sampling indexing is absent.
            #[cfg(test)]
            super::tests::reservation("victim_handle")?;
            let stored = store.shards[shard]
                .state
                .get_mut()
                .entries
                .get_key_value(victim)
                .expect("validated victim")
                .0;
            *slot = Some(Victim {
                key: Bytes::clone(stored),
                live: true,
                shard,
            });
        }
        Ok(plan)
    }
}
