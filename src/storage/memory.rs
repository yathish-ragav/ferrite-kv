//! Nominal resident charges. All byte arithmetic is wide before comparison.

use super::{Accounting, StorageError};

pub(super) const RESIDENT_ALLOWANCE: u128 = 256;

impl Accounting {
    pub(super) fn charge(self) -> u128 {
        // Both operands originate as usize on supported 32/64-bit targets.
        (self.entries as u128)
            .checked_mul(RESIDENT_ALLOWANCE)
            .and_then(|overhead| overhead.checked_add(self.payload_bytes as u128))
            .expect("resident charge fits wide arithmetic")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MemoryBudget(u128);

impl MemoryBudget {
    pub(super) fn new(bytes: usize) -> Result<Self, StorageError> {
        if (bytes as u128) < RESIDENT_ALLOWANCE {
            return Err(StorageError::InvalidLimits);
        }
        Ok(Self(bytes as u128))
    }

    pub(super) fn allows(self, charge: u128) -> bool {
        charge <= self.0
    }

    // The live admission check can use the effective budget directly without
    // maintaining nominal-share state. The nominal partition is independently
    // exercised here independently of the global pressure planner.
    #[cfg(test)]
    pub(super) fn nominal(self, shards: usize, index: usize) -> u128 {
        let shards = shards as u128;
        (self.0 / shards)
            .checked_add(u128::from((index as u128) < self.0 % shards))
            .expect("nominal share fits wide arithmetic")
    }

    pub(super) fn effective(self, global: Accounting, local: Accounting) -> u128 {
        let other = global
            .charge()
            .checked_sub(local.charge())
            .expect("local charge included in global total");
        self.0
            .checked_sub(other)
            .expect("committed charge within ceiling")
    }
}
