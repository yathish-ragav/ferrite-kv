//! Optional shard-local recency, dense keys and sampling state.

use bytes::Bytes;

use super::{ShardState, StorageError};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Stamp {
    pub(super) era: u64,
    pub(super) tick: u64,
}

impl Stamp {
    fn advance(&mut self) -> Self {
        if let Some(tick) = self.tick.checked_add(1) {
            self.tick = tick;
        } else if let Some(era) = self.era.checked_add(1) {
            self.era = era;
            self.tick = 0;
        }
        *self
    }
}

#[derive(Default)]
pub(super) struct ResidentIndex {
    pub(super) keys: Vec<Bytes>,
    pub(super) clock: Stamp,
    pub(super) sampler: super::sampling::Sampler,
}

impl ShardState {
    pub(super) fn touch(&mut self, key: &[u8]) {
        if let Some(index) = &mut self.index {
            self.entries.get_mut(key).expect("live resident").stamp = index.clock.advance();
        }
    }

    pub(super) fn get_live(&mut self, key: &[u8], now: impl FnOnce() -> u64) -> Option<Bytes> {
        let entry = self.entries.get(key)?;
        if !entry.is_live(now) {
            return None;
        }
        let value = entry.value.clone();
        self.touch(key);
        Some(value)
    }

    pub(super) fn exists_live(&mut self, key: &[u8], now: impl FnOnce() -> u64) -> bool {
        let live = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.is_live(now));
        if live {
            self.touch(key);
        }
        live
    }

    pub(super) fn remove_slot(&mut self, slot: Option<usize>) {
        if let Some(slot) = slot {
            let index = self.index.as_mut().expect("indexed resident");
            index.keys.swap_remove(slot);
            if let Some(moved) = index.keys.get(slot) {
                self.entries.get_mut(moved).expect("moved resident").slot = Some(slot);
            }
        }
    }

    /// Private construction only. No slots are changed before reservation
    /// succeeds. A first clone may promote Bytes backing before publication.
    pub(super) fn rebuild_index(&mut self) -> Result<(), StorageError> {
        let mut index = ResidentIndex::default();
        #[cfg(test)]
        super::exclusive::tests::reservation("rebuild_index")?;
        index
            .keys
            .try_reserve_exact(self.entries.len())
            .map_err(|_| StorageError::ReservationFailed)?;
        for (key, entry) in &mut self.entries {
            entry.slot = Some(index.keys.len());
            entry.stamp = Stamp::default();
            index.keys.push(key.clone());
        }
        self.index = Some(index);
        Ok(())
    }

    pub(super) fn valid_index(&self) -> bool {
        match &self.index {
            Some(index) => {
                index.keys.len() == self.entries.len()
                    && index.keys.iter().enumerate().all(|(slot, key)| {
                        self.entries
                            .get_key_value(key)
                            .is_some_and(|(stored, entry)| {
                                entry.slot == Some(slot) && key.as_ptr() == stored.as_ptr()
                            })
                    })
            }
            None => self.entries.values().all(|entry| entry.slot.is_none()),
        }
    }
}
