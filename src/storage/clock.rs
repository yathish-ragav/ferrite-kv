use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Called synchronously under storage guards. Never block or call back into storage.
pub(crate) trait Clock: Send + Sync {
    fn unix_ms(&self) -> Option<u64>;
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn unix_ms(&self) -> Option<u64> {
        unix_ms(SystemTime::now())
    }
}

fn unix_ms(time: SystemTime) -> Option<u64> {
    checked_millis(time.duration_since(UNIX_EPOCH).ok()?)
}

fn checked_millis(elapsed: Duration) -> Option<u64> {
    u64::try_from(elapsed.as_millis()).ok()
}

pub(super) struct StoreClock {
    source: Box<dyn Clock>,
    floor: AtomicU64,
    // Sticky until the maintenance driver can report it outside storage locks.
    pub(super) failed: AtomicBool,
}

impl StoreClock {
    pub(super) fn new(source: impl Clock + 'static) -> Self {
        Self {
            source: Box::new(source),
            floor: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        }
    }

    /// A new deadline requires a valid reading, even when the floor is available.
    pub(super) fn sample(&self) -> Option<u64> {
        let Some(raw) = self.source.unix_ms() else {
            self.failed.store(true, SeqCst);
            return None;
        };
        Some(raw.max(self.floor.fetch_max(raw, SeqCst)))
    }

    pub(super) fn floor(&self) -> u64 {
        self.floor.load(SeqCst)
    }

    pub(super) fn advance_floor(&mut self, time: u64) {
        self.floor.fetch_max(time, SeqCst);
    }

    pub(super) fn now_or_floor(&self) -> u64 {
        self.sample().unwrap_or_else(|| self.floor())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_milliseconds_are_checked_and_truncated() {
        assert_eq!(unix_ms(UNIX_EPOCH - Duration::from_millis(1)), None);
        assert_eq!(unix_ms(UNIX_EPOCH), Some(0));
        assert_eq!(unix_ms(UNIX_EPOCH + Duration::from_micros(1999)), Some(1));
        let max = Duration::from_millis(u64::MAX);
        assert_eq!(checked_millis(max), Some(u64::MAX));
        assert_eq!(checked_millis(max + Duration::from_millis(1)), None);
    }
}
