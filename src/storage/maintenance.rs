use std::sync::atomic::Ordering::SeqCst;

use super::{Accounting, ShardState, Store};
use crate::metrics::Field;

pub(super) const SHARDS_PER_CYCLE: usize = 8;
pub(super) const CANDIDATES_PER_SHARD: usize = 4;

/// Keep one driver per store across cycles. Scheduling belongs to the caller.
pub struct ExpirationMaintenance<'a> {
    store: &'a Store,
    next_shard: usize,
}

/// Structural work in one cycle, including unsuccessful lock attempts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaintenanceStats {
    pub shard_attempts: usize,
    pub accounting_attempts: usize,
    pub inspected: usize,
    pub removed: usize,
}

impl Store {
    pub fn expiration_maintenance(&self) -> ExpirationMaintenance<'_> {
        ExpirationMaintenance {
            store: self,
            next_shard: 0,
        }
    }
}

impl ExpirationMaintenance<'_> {
    /// Try at most eight distinct shards and four candidates each. A busy
    /// shard or accounting lock costs a visit and never queues a waiter.
    pub fn cycle(&mut self) -> MaintenanceStats {
        let mut work = MaintenanceStats::default();
        let shards = &self.store.shards;
        for _ in 0..SHARDS_PER_CYCLE.min(shards.len()) {
            let index = self.next_shard;
            self.next_shard = (index + 1) % shards.len();
            work.shard_attempts += 1;
            let Ok(mut shard) = shards[index].state.try_lock() else {
                continue;
            };
            if shard.volatile == 0 {
                continue;
            }
            work.accounting_attempts += 1;
            let Ok(mut usage) = self.store.accounting.try_lock() else {
                continue;
            };
            let Some(now) = self.store.clock.sample() else {
                continue;
            };

            let mut next = *usage;
            let (inspected, removed) = shard.sweep(&mut next, now, CANDIDATES_PER_SHARD);
            *usage = next;
            self.store.publish_accounting(next);
            if let Some(m) = &self.store.metrics {
                m.add(Field::ExpiredRemovedTotal, removed as u128);
            }
            work.inspected += inspected;
            work.removed += removed;
        }
        if let Some(m) = &self.store.metrics {
            m.maintenance(work.inspected, work.removed);
        }
        work
    }

    /// Consume coalesced failures from both foreground commands and cleanup.
    pub fn take_clock_failure(&self) -> bool {
        self.store.clock.failed.swap(false, SeqCst)
    }
}

impl ShardState {
    pub(super) fn sweep(
        &mut self,
        usage: &mut Accounting,
        now: u64,
        limit: usize,
    ) -> (usize, usize) {
        // Fix the bound before unlinking. Each original member can be
        // inspected at most once, even when only one live key remains.
        let inspected = limit.min(self.volatile);
        let mut removed = 0;
        for _ in 0..inspected {
            let key = self.cursor.as_ref().expect("nonempty volatile list");
            let links = self.entries[key]
                .expiration
                .as_ref()
                .expect("linked volatile member");
            if links.remaining(now).is_some() {
                self.cursor = Some(links.next.clone());
            } else {
                // The common unlink advances or clears the cursor.
                let key = key.clone();
                self.remove_charged(&key, usage, || now);
                removed += 1;
            }
        }
        (inspected, removed)
    }
}
