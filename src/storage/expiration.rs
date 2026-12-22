use bytes::Bytes;

use super::{Accounting, Entry, ShardState, Store, release};
use crate::metrics::Field;

/// Storage preserves milliseconds, including zero at exact deadline equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ttl {
    Missing,
    Permanent,
    RemainingMillis(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpireError {
    OutOfRange,
    ClockUnavailable,
}

impl std::fmt::Display for ExpireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OutOfRange => "expiration deadline out of range",
            Self::ClockUnavailable => "expiration clock unavailable",
        })
    }
}

impl std::error::Error for ExpireError {}

/// Links share the normalized map keys and survive bucket relocation.
pub(super) struct Expiration {
    pub(super) deadline: i64,
    pub(super) prev: Bytes,
    pub(super) next: Bytes,
}

impl Expiration {
    pub(super) fn remaining(&self, now: u64) -> Option<u64> {
        let deadline = u64::try_from(self.deadline).expect("nonnegative Unix deadline");
        deadline.checked_sub(now)
    }
}

impl Entry {
    pub(super) fn is_live(&self, now: impl FnOnce() -> u64) -> bool {
        self.expiration
            .as_ref()
            .is_none_or(|e| e.remaining(now()).is_some())
    }
}

impl ShardState {
    fn links_mut(&mut self, key: &Bytes) -> &mut Expiration {
        self.entries
            .get_mut(key)
            .and_then(|entry| entry.expiration.as_mut())
            .expect("linked key has an expiration")
    }

    fn link(&mut self, key: &[u8], deadline: i64, usage: &mut Accounting) {
        // Append just before the cursor. For a singleton the two edits
        // target different fields of the same neighbor.
        let stored = self
            .entries
            .get_key_value(key)
            .expect("resident under shard lock")
            .0
            .clone();
        self.splice_in(stored, deadline);
        self.volatile = self
            .volatile
            .checked_add(1)
            .expect("bounded by shard length");
        usage.volatile = usage
            .volatile
            .checked_add(1)
            .expect("bounded by resident count");
    }

    /// The key handle has already been shared. Further clones only retain it.
    pub(super) fn splice_in(&mut self, stored: Bytes, deadline: i64) {
        let (prev, next) = if let Some(head) = self.cursor.clone() {
            let tail = self.links_mut(&head).prev.clone();
            self.links_mut(&tail).next = stored.clone();
            self.links_mut(&head).prev = stored.clone();
            (tail, head)
        } else {
            self.cursor = Some(stored.clone());
            (stored.clone(), stored.clone())
        };
        let entry = self
            .entries
            .get_mut(&stored)
            .expect("resident under shard lock");
        entry.expiration = Some(Expiration {
            deadline,
            prev,
            next,
        });
    }

    /// The caller has detached this record from its entry under both guards.
    pub(super) fn unlink(&mut self, key: &[u8], links: Expiration, usage: &mut Accounting) {
        self.volatile = self.volatile.checked_sub(1).expect("linked shard member");
        usage.volatile = usage
            .volatile
            .checked_sub(1)
            .expect("charged volatile resident");
        self.splice_out(key, links);
    }

    pub(super) fn splice_out(&mut self, key: &[u8], links: Expiration) {
        if self.volatile == 0 {
            self.cursor = None;
            return;
        }
        self.links_mut(&links.prev).next = links.next.clone();
        self.links_mut(&links.next).prev = links.prev;
        if self.cursor.as_deref() == Some(key) {
            self.cursor = Some(links.next);
        }
    }

    /// Reclaim even an expired resident, counting only a live deletion.
    pub(super) fn remove_charged(
        &mut self,
        key: &[u8],
        usage: &mut Accounting,
        now: impl FnOnce() -> u64,
    ) -> bool {
        self.remove_resident(key, usage, |entry| entry.is_live(now))
            .unwrap_or(false)
    }

    /// Remove a prepared or foreground resident using the same accounting and indexes.
    pub(super) fn remove_resident<T>(
        &mut self,
        key: &[u8],
        usage: &mut Accounting,
        observe: impl FnOnce(&Entry) -> T,
    ) -> Option<T> {
        let (stored, entry) = self.entries.remove_entry(key)?;
        let result = observe(&entry);
        if let Some(links) = entry.expiration {
            self.unlink(&stored, links, usage);
        }
        self.remove_slot(entry.slot);
        self.residents = self
            .residents
            .checked_sub(1)
            .expect("removed local resident");
        self.payload_bytes = release(release(self.payload_bytes, stored.len()), entry.value.len());
        usage.entries = usage
            .entries
            .checked_sub(1)
            .expect("removed entry was charged");
        usage.payload_bytes = release(
            release(usage.payload_bytes, stored.len()),
            entry.value.len(),
        );
        Some(result)
    }

    pub(super) fn live_count(&self, now: u64) -> usize {
        let mut count = self.entries.len();
        let Some(mut key) = self.cursor.as_ref() else {
            return count;
        };
        for _ in 0..self.volatile {
            let links = self.entries[key]
                .expiration
                .as_ref()
                .expect("linked volatile member");
            if links.remaining(now).is_none() {
                count = count.checked_sub(1).expect("expired resident");
            }
            key = &links.next;
        }
        count
    }
}

pub(super) fn deadline_at(now: u64, duration: i64) -> Result<i64, ExpireError> {
    i64::try_from(now)
        .ok()
        .and_then(|t| t.checked_add(duration))
        .ok_or(ExpireError::OutOfRange)
}

impl Store {
    /// Return a live key's remaining time without reclaiming expired residents.
    pub async fn ttl(&self, key: &[u8]) -> Ttl {
        let mut shard = self.shards[self.shard_index(key)].state.lock().await;
        shard.ttl_live(key, || self.clock.now_or_floor())
    }
}

impl ShardState {
    pub(super) fn ttl_live(&mut self, key: &[u8], now: impl FnOnce() -> u64) -> Ttl {
        let Some(entry) = self.entries.get(key) else {
            return Ttl::Missing;
        };
        let ttl = match &entry.expiration {
            None => Ttl::Permanent,
            Some(links) => links
                .remaining(now())
                .map_or(Ttl::Missing, Ttl::RemainingMillis),
        };
        if ttl != Ttl::Missing {
            self.touch(key);
        }
        ttl
    }
}

impl Store {
    /// Assign seconds from the protected decision, or immediately delete for
    /// nonpositive seconds. Only a live target yields true.
    pub async fn expire(&self, key: &[u8], seconds: i64) -> Result<bool, ExpireError> {
        let duration = if seconds > 0 {
            seconds.checked_mul(1000).ok_or(ExpireError::OutOfRange)?
        } else {
            0
        };
        let mut shard = self.shards[self.shard_index(key)].state.lock().await;
        let mut usage = self.accounting.lock().await;
        if duration == 0 {
            let removed =
                shard.remove_resident(key, &mut usage, |e| e.is_live(|| self.clock.now_or_floor()));
            if let (Some(false), Some(m)) = (removed, &self.metrics) {
                m.inc(Field::ExpiredRemovedTotal);
            }
            self.publish_accounting(*usage);
            return Ok(removed == Some(true));
        }

        // Validate the absolute time even for missing or already expired keys.
        let now = self.clock.sample().ok_or(ExpireError::ClockUnavailable)?;
        let deadline = deadline_at(now, duration)?;
        let Some(entry) = shard.entries.get_mut(key) else {
            return Ok(false);
        };
        if let Some(links) = &mut entry.expiration {
            if links.remaining(now).is_none() {
                shard.remove_charged(key, &mut usage, || now);
                if let Some(m) = &self.metrics {
                    m.inc(Field::ExpiredRemovedTotal);
                }
                self.publish_accounting(*usage);
                return Ok(false);
            }
            links.deadline = deadline;
        } else {
            shard.link(key, deadline, &mut usage);
        }
        shard.touch(key);
        Ok(true)
    }
}
