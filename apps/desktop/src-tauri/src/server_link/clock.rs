//! The clocks of the offline countdown: a monotonic one for time that passes
//! while the app runs, and the wall clock for time that passed while it was
//! closed (see [`super::offline`]).

use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where the link logic reads the time. Tests use [`TestClock`].
pub trait Clock: Send + Sync + fmt::Debug + 'static {
    /// Time since an arbitrary fixed point in this process; never goes back.
    fn monotonic(&self) -> Duration;
    /// The wall clock, in Unix seconds. It can be set back or forward by
    /// anyone who controls the computer.
    fn wall(&self) -> i64;
}

/// The real clocks.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    /// A clock whose monotonic time starts now.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn monotonic(&self) -> Duration {
        self.start.elapsed()
    }

    fn wall(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    }
}

/// A clock the test moves by hand.
#[cfg(test)]
#[derive(Debug)]
pub struct TestClock {
    state: std::sync::Mutex<(Duration, i64)>,
}

#[cfg(test)]
impl TestClock {
    /// Monotonic time zero, the wall clock at `wall`.
    pub(crate) fn new(wall: i64) -> Self {
        Self {
            state: std::sync::Mutex::new((Duration::ZERO, wall)),
        }
    }

    /// Both clocks move forward by `seconds` (time passes).
    pub(crate) fn pass(&self, seconds: u64) {
        let mut state = self.state.lock().unwrap();
        state.0 += Duration::from_secs(seconds);
        state.1 += i64::try_from(seconds).unwrap();
    }

    /// Only the monotonic clock moves, by `millis` (less than a second of
    /// the wall clock).
    pub(crate) fn pass_mono_millis(&self, millis: u64) {
        self.state.lock().unwrap().0 += Duration::from_millis(millis);
    }

    /// Only the wall clock changes (someone sets the date).
    pub(crate) fn set_wall(&self, wall: i64) {
        self.state.lock().unwrap().1 = wall;
    }

    /// Only the wall clock moves (the app was closed; a new process starts
    /// its monotonic clock again, which [`super::LinkHost`] handles by reading
    /// the saved wall time).
    pub(crate) fn pass_wall_only(&self, seconds: i64) {
        self.state.lock().unwrap().1 += seconds;
    }
}

#[cfg(test)]
impl Clock for TestClock {
    fn monotonic(&self) -> Duration {
        self.state.lock().unwrap().0
    }

    fn wall(&self) -> i64 {
        self.state.lock().unwrap().1
    }
}
