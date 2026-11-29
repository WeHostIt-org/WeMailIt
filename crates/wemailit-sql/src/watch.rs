//! [`Conn::watch`]: a deadline and a cancel flag for the statements run
//! meanwhile (the engine's search and recipient lookups).
//!
//! - **SQLite:** a progress handler, installed when the connection is
//!   wrapped, checks the open watch every [`PROGRESS_STEPS`] virtual-machine
//!   steps and interrupts the statement once the deadline has passed or the
//!   flag is set. While no watch is open each check costs an atomic load
//!   and an uncontended lock of the cancel flag's mutex.
//! - **PostgreSQL:** a helper thread, alive while the watch is open, polls
//!   the deadline and the flag every [`PG_POLL`] and, while either holds,
//!   sends one cancel request to each statement that runs (none while the
//!   connection is idle). A request can arrive after its statement finished;
//!   when the watch closes, the connection takes any that may still be on
//!   their way before it runs anything else (see
//!   [`crate::CancelHandle::cancel`]), so no statement after the watch is
//!   stopped by it.
//!
//! Either way the statement fails with [`crate::ErrorClass::Cancelled`]; the
//! caller tells a timeout from a cancel with [`Watch::expired`] and
//! [`Watch::cancelled`], as both look the same to the database.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::conn::Conn;
use crate::{Error, Result};

/// SQLite virtual-machine steps between two checks of the open watch.
pub const PROGRESS_STEPS: i32 = 1000;

/// How often the PostgreSQL watch thread looks at the deadline and the flag.
pub const PG_POLL: Duration = Duration::from_millis(20);

/// Nanoseconds since a fixed point in this process (never 0).
fn monotonic_nanos() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

/// The open watch of one connection.
#[derive(Debug, Default)]
pub(crate) struct WatchState {
    /// [`monotonic_nanos`] past which statements stop; 0: no deadline.
    deadline: AtomicU64,
    /// Set by another thread to stop the statements.
    cancel: Mutex<Option<Arc<AtomicBool>>>,
}

impl WatchState {
    fn passed(&self) -> bool {
        let at = self.deadline.load(Ordering::Relaxed);
        at != 0 && monotonic_nanos() >= at
    }

    fn flagged(&self) -> bool {
        self.cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }

    fn should_stop(&self) -> bool {
        self.passed() || self.flagged()
    }

    /// Closes the open watch, if any.
    pub(crate) fn clear(&self) {
        self.deadline.store(0, Ordering::Relaxed);
        *self.cancel.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Installs the progress handler that enforces `state` on a SQLite
/// connection.
pub(crate) fn install_sqlite(
    conn: &mut rusqlite::Connection,
    state: &Arc<WatchState>,
) -> rusqlite::Result<()> {
    let state = state.clone();
    conn.progress_handler(PROGRESS_STEPS, Some(move || state.should_stop()))
}

/// An open [`Conn::watch`]; dropping it closes the watch (and restores the
/// one it replaced, if watches nest).
#[must_use = "the watch closes when dropped"]
pub struct Watch<'c> {
    conn: &'c Conn,
    at: u64,
    cancel: Option<Arc<AtomicBool>>,
    previous: (u64, Option<Arc<AtomicBool>>),
    #[cfg(feature = "postgres")]
    watcher: Option<Watcher>,
}

impl std::fmt::Debug for Watch<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("expired", &self.expired())
            .field("cancelled", &self.cancelled())
            .finish_non_exhaustive()
    }
}

impl Watch<'_> {
    /// True once the deadline has passed.
    pub fn expired(&self) -> bool {
        monotonic_nanos() >= self.at
    }

    /// True once the cancel flag is set.
    pub fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        // The thread is joined first: after this no request is sent, and
        // every one sent is counted.
        #[cfg(feature = "postgres")]
        drop(self.watcher.take());
        let state = self.conn.watch_state();
        let (at, cancel) = self.previous.clone();
        state.deadline.store(at, Ordering::Relaxed);
        *state.cancel.lock().unwrap_or_else(PoisonError::into_inner) = cancel;
        // A request that is still on its way must not stop what runs next
        // (the enclosing transaction's ROLLBACK, the next caller's query).
        self.conn.settle_cancels();
    }
}

/// The PostgreSQL watch thread.
#[cfg(feature = "postgres")]
struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "postgres")]
impl Watcher {
    fn start(conn: &Conn) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = conn.cancel_handle();
        let state = conn.watch_state().clone();
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("wemailit-sql-watch".into())
            .spawn(move || {
                // The statement a request was last sent for: one request per
                // statement, so none is left over for the next one.
                let mut last = 0u64;
                while !stopped.load(Ordering::Relaxed) {
                    if state.should_stop() {
                        // Only a running statement is cancelled; a failure
                        // to send is retried at the next poll.
                        let _ = handle.cancel_once(&mut last);
                    }
                    std::thread::park_timeout(PG_POLL);
                }
            })
            .map_err(|_| Error::Config("the statement watch thread could not start".into()))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

#[cfg(feature = "postgres")]
impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Conn {
    /// Stops every statement run on this connection while the returned
    /// guard lives, once `timeout` has passed or `cancel` is set (by another
    /// thread). A stopped statement fails with
    /// [`crate::ErrorClass::Cancelled`]; [`Watch::expired`] and
    /// [`Watch::cancelled`] tell why. See the module documentation for how
    /// each back end does it.
    ///
    /// A watch opened while another is open replaces it until dropped.
    ///
    /// # Errors
    ///
    /// SQLite: the progress handler could not be installed when the
    /// connection was wrapped. PostgreSQL: the watch thread cannot start.
    pub fn watch(&self, timeout: Duration, cancel: Option<Arc<AtomicBool>>) -> Result<Watch<'_>> {
        if self.dialect() == crate::Dialect::Sqlite && !self.watch_installed() {
            return Err(Error::Config(
                "the SQLite progress handler is not installed".into(),
            ));
        }
        let nanos = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
        let at = monotonic_nanos().saturating_add(nanos);
        let state = self.watch_state();
        let previous = (
            state.deadline.swap(at, Ordering::Relaxed),
            std::mem::replace(
                &mut *state.cancel.lock().unwrap_or_else(PoisonError::into_inner),
                cancel.clone(),
            ),
        );
        let mut watch = Watch {
            conn: self,
            at,
            cancel,
            previous,
            #[cfg(feature = "postgres")]
            watcher: None,
        };
        #[cfg(feature = "postgres")]
        if self.dialect() == crate::Dialect::Postgres {
            watch.watcher = Some(Watcher::start(self)?);
        }
        #[cfg(not(feature = "postgres"))]
        let _ = &mut watch;
        Ok(watch)
    }

    /// True while a [`Conn::watch`] is open and its deadline has passed (for
    /// loops that run many short statements and should stop between them).
    pub fn watch_expired(&self) -> bool {
        self.watch_state().passed()
    }

    /// A handle another thread can hold to see whether a watch with a
    /// cancel flag is open on this connection (tests wait on it before
    /// setting the flag).
    pub fn watch_probe(&self) -> WatchProbe {
        WatchProbe(self.watch_state().clone())
    }
}

/// See [`Conn::watch_probe`].
#[derive(Debug, Clone)]
pub struct WatchProbe(Arc<WatchState>);

impl WatchProbe {
    /// True while a watch with a cancel flag is open on the connection.
    pub fn has_cancel_flag(&self) -> bool {
        self.0
            .cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDLESS: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) \
                           SELECT count(*) FROM c";

    #[test]
    fn a_deadline_stops_a_sqlite_statement() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        let watch = conn.watch(Duration::from_millis(100), None).unwrap();
        let err = conn
            .query_row(ENDLESS, (), |r| r.get::<i64>(0))
            .unwrap_err();
        assert!(err.is_cancelled(), "{err}");
        assert!(watch.expired() && !watch.cancelled());
        assert!(conn.watch_expired());
        drop(watch);
        assert!(!conn.watch_expired());
        // Closed: statements run freely again.
        let n: i64 = conn
            .query_row(
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 100000) \
                 SELECT count(*) FROM c",
                (),
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 100_000);
    }

    #[test]
    fn a_cancel_flag_stops_a_sqlite_statement() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let watch = conn
            .watch(Duration::from_secs(3600), Some(flag.clone()))
            .unwrap();
        let probe = conn.watch_probe();
        assert!(probe.has_cancel_flag());
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                flag.store(true, Ordering::Relaxed);
            });
            let err = conn
                .query_row(ENDLESS, (), |r| r.get::<i64>(0))
                .unwrap_err();
            assert!(err.is_cancelled(), "{err}");
        });
        assert!(watch.cancelled() && !watch.expired());
        drop(watch);
        assert!(!probe.has_cancel_flag());
    }

    #[test]
    fn nested_watches_restore_the_outer_one() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        let outer = conn.watch(Duration::ZERO, None).unwrap();
        assert!(conn.watch_expired());
        {
            let _inner = conn.watch(Duration::from_secs(3600), None).unwrap();
            assert!(!conn.watch_expired());
        }
        assert!(conn.watch_expired());
        drop(outer);
        assert!(!conn.watch_expired());
        conn.reset_after_panic();
        assert!(!conn.watch_expired());
    }
}
