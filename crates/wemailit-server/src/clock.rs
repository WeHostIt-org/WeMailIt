//! Wall-clock time in whole Unix seconds, replaceable in tests.
//!
//! Session lifetimes, setup sessions and throttling all read time through a
//! [`Clock`] so tests can move time forward instead of sleeping.

use std::sync::{
    atomic::{AtomicI64, Ordering},
    Arc,
};
use std::time::{SystemTime, UNIX_EPOCH};

/// A source of the current time in Unix seconds.
#[derive(Debug, Clone)]
pub struct Clock(Arc<Inner>);

#[derive(Debug)]
enum Inner {
    System,
    Manual(AtomicI64),
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl Clock {
    /// The system clock.
    pub fn system() -> Self {
        Self(Arc::new(Inner::System))
    }

    /// A clock that stands still at `start` until [`Clock::advance`] moves it.
    /// Meant for tests.
    pub fn manual(start: i64) -> Self {
        Self(Arc::new(Inner::Manual(AtomicI64::new(start))))
    }

    /// The current time in seconds since the Unix epoch.
    pub fn now(&self) -> i64 {
        match &*self.0 {
            Inner::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX)),
            Inner::Manual(t) => t.load(Ordering::SeqCst),
        }
    }

    /// Moves a manual clock forward by `seconds`. Does nothing on the system clock.
    pub fn advance(&self, seconds: i64) {
        if let Inner::Manual(t) = &*self.0 {
            t.fetch_add(seconds, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_advances_and_system_clock_is_sane() {
        let c = Clock::manual(1000);
        assert_eq!(c.now(), 1000);
        c.advance(60);
        assert_eq!(c.now(), 1060);
        assert!(Clock::system().now() > 1_700_000_000);
    }
}
