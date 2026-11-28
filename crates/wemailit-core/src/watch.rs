//! New mail arrives promptly: an account's Inbox watched with IMAP IDLE
//! (RFC 2177), shared by the hosts.
//!
//! For each account that background sync covers ([`crate::background`]), the
//! loop keeps one extra connection in IDLE on the Inbox, opened with
//! [`crate::OwnerHandle::watch_inbox`]. When the server reports a change
//! (`EXISTS`, `EXPUNGE`, `VANISHED` or a flag `FETCH`), the watcher only
//! *tells* the loop ([`WatchControl`]); the loop then makes the account's
//! background sync due soon ([`crate::background::Schedule::changed`]), so the
//! sync runs through the very same path as every background sync: the host's
//! sync slot, the engine's sync lock, the connection limits, the time limit
//! and the budget, and never beside another sync of the account or the
//! person. The watcher itself never writes anything.
//!
//! # Rules
//!
//! - **Only after a sync**: a watcher starts only once a sync of the account
//!   worked with the password (credential) the watcher would use, and the
//!   engine remembers whether that sync found the `IDLE` capability. Until a
//!   sync found it, the watcher does not connect at all
//!   ([`WatchEnd::NotOffered`]), so a server without IDLE sees exactly what it
//!   saw before: syncs, and no other connection.
//! - **Read-only**: the watcher sends only what connecting and signing in
//!   take (`STARTTLS` when the account uses it, `CAPABILITY`, `LOGIN` or
//!   `AUTHENTICATE PLAIN`), then `EXAMINE INBOX` (read-only; with
//!   `(CONDSTORE)` when the server offers it), `IDLE`, `DONE` and `LOGOUT`.
//! - **Caught up after connecting**: what `EXAMINE` reports (`UIDVALIDITY`,
//!   `UIDNEXT`, `HIGHESTMODSEQ`, or the message count without mod-sequences)
//!   is compared with what the store knows of the Inbox; when they differ
//!   (mail came while no watcher was connected, for example during a
//!   reconnect), one change is reported.
//! - **Re-IDLE**: every [`IDLE_REARM`] (25 minutes; servers may drop an IDLE
//!   after 30), and after [`IDLE_SILENCE`] without a single line from the
//!   server, the IDLE is ended with `DONE` and started again: the server must
//!   answer within [`WATCH_STOP_WAIT`], so a connection that died without a
//!   word is noticed within minutes. A server that ends an IDLE by itself
//!   (tagged `OK`) is idled again; more than [`IDLE_QUICK_ENDS`] such ends in
//!   a row within [`IDLE_QUICK_END`] each count as a failure.
//! - **Ends cleanly** (`DONE`, then `LOGOUT`, each bounded by
//!   [`WATCH_STOP_WAIT`]) when the loop stops (shutdown), when the account
//!   leaves background sync (signed out, idle, "Only When I Press Sync", no
//!   usable password, parked after a refused password), and when its password
//!   or servers change ([`WatchEnd::Restart`]). A stop is seen at every step,
//!   also while waiting for the server to accept `IDLE`; one that cuts a
//!   response short drops the connection (no `DONE` on a half-read stream).
//!   When the account is removed the connection is dropped at once, so the
//!   removal never waits on the server.
//! - **Errors**: a watcher that had been idling and then failed (connection,
//!   server, time-out) is started again after [`WATCH_RETRY`] × 2ⁿ⁻¹ (n
//!   failures in a row, at most the scheduler's `max_backoff`, with its
//!   jitter); one that had run for [`WATCH_HEALTHY`] counts as the first
//!   failure again. One that failed before it reached IDLE, after it had sent
//!   the password (any answer to the sign-in other than OK, a time-out),
//!   waits for the account's next sync that works ([`WatchEnd::AwaitSync`]),
//!   so a watcher never signs in more often than syncs do. A refused password
//!   is never retried: the account is parked exactly as after a background
//!   sync whose password was refused, and the host records it the same way.
//!   After a password or server change the watcher also waits for a sync with
//!   the new ones.
//! - **Bounded**: one watcher per account, at most
//!   [`crate::background::BackgroundSyncConfig::max_watchers`] in the loop
//!   (default [`MAX_WATCHERS`]) and, in the engine, at most
//!   [`crate::EngineLimits::max_watchers`] connections in all and
//!   [`crate::EngineLimits::max_watchers_per_owner`] per owner (defaults 64
//!   and 8), counted apart from the connections of syncs, sending and
//!   reading. Responses are bounded by [`crate::imap`]'s watch limits (64 KiB
//!   per response, line and literals together; 1 MiB per IDLE). However many
//!   changes a server reports, at most one report per watcher waits for the
//!   loop.
//! - **Debounced**: a change makes the account due after
//!   [`crate::background::BackgroundSyncConfig::watch_debounce`] (2 s), and
//!   never sooner than `watch_min_gap` (30 s) after the account's last sync
//!   (background or pressed) or WeMailIt's own last change of its mail on the
//!   server (marking read, moving, deleting) ended: what WeMailIt did itself
//!   is reported back by the server too, and costs at most one sync that gap
//!   later. A change while it syncs makes it due that gap after the sync. An
//!   account waiting after failures keeps its wait. A change is never lost:
//!   until a background sync that started after it worked, every sync of the
//!   account that ends is followed by another one that gap later.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use crate::background::{jittered_by, Attempt};
use crate::MailError;

/// How long one IDLE lasts before it is ended and started again: servers
/// may drop an IDLE after 30 minutes (RFC 2177).
pub const IDLE_REARM: Duration = Duration::from_mins(25);

/// How long an IDLE may go without a single line from the server before it
/// is ended and started again (which the server must answer at once): a
/// connection that died without a word (a router that forgot it, a laptop
/// that slept) is noticed within this plus [`WATCH_STOP_WAIT`]. Dovecot says
/// `* OK Still here` every 2 minutes; renewing keeps quiet links open too.
pub const IDLE_SILENCE: Duration = Duration::from_mins(4);

/// An IDLE the server ended by itself sooner than this counts as a quick
/// end ([`IDLE_QUICK_ENDS`]).
pub const IDLE_QUICK_END: Duration = Duration::from_mins(1);

/// More quick ends in a row than this fail the watcher (it then backs off):
/// a server that ends every IDLE at once is not idled again and again.
pub const IDLE_QUICK_ENDS: u32 = 3;

/// The most watchers the background loop runs at once (default of
/// [`crate::background::BackgroundSyncConfig::max_watchers`]) and the most
/// watcher connections in the engine (default of
/// [`crate::EngineLimits::max_watchers`]): the server's background sync
/// covers only people active in the last 30 minutes, and each watcher is one
/// idle TCP connection with small buffers.
pub const MAX_WATCHERS: usize = 64;

/// The most watcher connections per owner (default of
/// [`crate::EngineLimits::max_watchers_per_owner`]); the owner's other
/// accounts still sync at their interval.
pub const MAX_WATCHERS_PER_OWNER: usize = 8;

/// The wait after a reported change before the account's sync is due.
pub const WATCH_DEBOUNCE: Duration = Duration::from_secs(2);

/// The least time between the end of an account's sync (or of WeMailIt's own
/// change of its mail) and a sync made due by a change.
pub const WATCH_MIN_GAP: Duration = Duration::from_secs(30);

/// The wait before a watcher that failed while idling is started again
/// (doubled per failure in a row).
pub const WATCH_RETRY: Duration = Duration::from_secs(30);

/// A watcher that ran this long before it failed counts as failing for the
/// first time.
pub const WATCH_HEALTHY: Duration = Duration::from_mins(5);

/// The wait before a watcher that could not get a connection slot, or whose
/// account was not there, is tried again.
pub const WATCH_BUSY_RETRY: Duration = Duration::from_mins(5);

/// The longest wait for `DONE` and for `LOGOUT` each when a watcher ends, and
/// for the loop's watchers to end when it stops.
pub const WATCH_STOP_WAIT: Duration = Duration::from_secs(5);

/// The longest wait for the server to accept `IDLE` (its `+`).
pub const WATCH_IDLE_START: Duration = Duration::from_secs(30);

/// The longest a watcher takes to connect, sign in and open the Inbox.
pub const WATCH_SETUP_TIMEOUT: Duration = Duration::from_mins(2);

/// How a watch ended without an error ([`crate::OwnerHandle::watch_inbox`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEnd {
    /// The account's last sync did not find `IDLE` (or none ran yet), or the
    /// server no longer offers it: nothing is watched.
    NotOffered,
    /// It was asked to stop ([`WatchStopper::stop`]), also before it started.
    Stopped,
    /// The account's password or servers changed: start again once a sync
    /// with the new ones worked.
    Restart,
    /// It failed after it had sent the password and before it reached IDLE
    /// (the server answered the sign-in with something else than OK and
    /// than a refusal, or did not answer in time, or refused `EXAMINE` or
    /// `IDLE`): start again only after the account's next sync that works.
    AwaitSync,
}

/// When WeMailIt itself last changed an account's mail on the server
/// (`UID STORE`, `UID MOVE`, `UID COPY`, `UID EXPUNGE`), marked by the
/// engine's own connections before and after each such command. The server
/// reports these changes to the watcher too; this tells them apart from
/// changes made elsewhere ([`WatchControl::new`]).
#[derive(Debug, Default)]
pub(crate) struct Activity(Mutex<Option<Instant>>);

impl Activity {
    /// Marks a change made now.
    pub fn note(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
    }

    /// The last change marked.
    pub fn last(&self) -> Option<Instant> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What tells about a change: called with when WeMailIt itself last changed
/// the account's mail on the server, if it did.
type Notifier = Arc<dyn Fn(Option<Instant>) + Send + Sync>;

/// What a watcher is given: when to stop, and whom to tell about a change.
/// Made by the background loop; the hosts hand it on to
/// [`crate::OwnerHandle::watch_inbox`].
pub struct WatchControl {
    stop: watch::Receiver<bool>,
    also: Option<watch::Receiver<bool>>,
    changed: Notifier,
}

impl std::fmt::Debug for WatchControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchControl").finish_non_exhaustive()
    }
}

/// Stops the watcher of a [`WatchControl`]; dropping it stops it too.
#[derive(Debug)]
pub struct WatchStopper {
    tx: watch::Sender<bool>,
}

impl WatchStopper {
    /// Asks the watcher to end (`DONE`, `LOGOUT`).
    pub fn stop(&self) {
        self.tx.send_replace(true);
    }
}

/// Completes once `rx` says stop, or its stopper is gone.
async fn until_stop(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

impl WatchControl {
    /// A control that calls `changed` for every change reported (with when
    /// WeMailIt itself last changed the account's mail on the server, if it
    /// did), and its stopper.
    pub fn new(changed: impl Fn(Option<Instant>) + Send + Sync + 'static) -> (Self, WatchStopper) {
        let (tx, stop) = watch::channel(false);
        (
            Self {
                stop,
                also: None,
                changed: Arc::new(changed),
            },
            WatchStopper { tx },
        )
    }

    /// This control with a second way to stop it (a host that ends a watch
    /// itself, for example when the person's session ended): the watcher
    /// stops when either stopper says so.
    #[must_use]
    pub fn with_stopper(mut self) -> (Self, WatchStopper) {
        let (tx, also) = watch::channel(false);
        self.also = Some(also);
        (self, WatchStopper { tx })
    }

    /// Completes once the watcher is asked to stop.
    pub(crate) async fn stopped(&mut self) {
        match &mut self.also {
            Some(also) => {
                tokio::select! {
                    () = until_stop(&mut self.stop) => {}
                    () = until_stop(also) => {}
                }
            }
            None => until_stop(&mut self.stop).await,
        }
    }

    /// Whether it was asked to stop already.
    pub(crate) fn is_stopped(&self) -> bool {
        let asked = |rx: &watch::Receiver<bool>| *rx.borrow() || rx.has_changed().is_err();
        asked(&self.stop) || self.also.as_ref().is_some_and(asked)
    }

    /// What tells about a change.
    pub(crate) fn notifier(&self) -> Notifier {
        self.changed.clone()
    }
}

/// How one watcher ended, as the background loop books it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watched {
    /// Not offered: tried again after the account's next sync that worked.
    NotOffered,
    /// It was asked to stop: may start again at once.
    Stopped,
    /// The password or servers changed: started again after the account's
    /// next sync that worked.
    Restart,
    /// Failed before it reached IDLE after sending the password: tried again
    /// after the account's next sync that worked.
    AwaitSync,
    /// No connection slot: tried again after [`WATCH_BUSY_RETRY`].
    Busy,
    /// The account is gone or has no password: tried again after
    /// [`WATCH_BUSY_RETRY`] if it still takes part.
    Skipped,
    /// The mail server refused the password: the account is parked.
    PasswordRefused,
    /// Anything else: started again with backoff.
    Failed,
}

impl Watched {
    /// A short name for the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotOffered => "not_offered",
            Self::Stopped => "stopped",
            Self::Restart => "restart",
            Self::AwaitSync => "await_sync",
            Self::Busy => "busy",
            Self::Skipped => "skipped",
            Self::PasswordRefused => "password_refused",
            Self::Failed => "failed",
        }
    }

    /// How a watch with `result` went, by the same rules as a sync
    /// ([`Attempt::of_error`]).
    pub fn of(result: &Result<WatchEnd, MailError>) -> Self {
        match result {
            Ok(WatchEnd::NotOffered) => Self::NotOffered,
            Ok(WatchEnd::Stopped) => Self::Stopped,
            Ok(WatchEnd::Restart) => Self::Restart,
            Ok(WatchEnd::AwaitSync) => Self::AwaitSync,
            Err(e) => match Attempt::of_error(e) {
                Attempt::Busy => Self::Busy,
                Attempt::Skipped => Self::Skipped,
                Attempt::PasswordRefused => Self::PasswordRefused,
                Attempt::Failed | Attempt::Synced => Self::Failed,
            },
        }
    }
}

/// The timing of a [`Watches`] planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WatchTiming {
    pub retry: Duration,
    pub max_backoff: Duration,
    pub jitter_percent: u32,
}

#[derive(Debug)]
enum WatchState {
    /// Running since then, with the credential it started with; `stopping`
    /// once asked to stop.
    Running {
        credential: u64,
        since: Instant,
        stopping: bool,
    },
    /// Not running; may start at this time.
    Waiting(Instant),
    /// Waits for the account's next sync that works: the server did not
    /// offer IDLE, the watcher failed before reaching IDLE, the password was
    /// refused, or the password or servers changed.
    AwaitSync,
}

#[derive(Debug)]
struct WatchEntry {
    state: WatchState,
    failures: u32,
    /// The credential the account's last sync that worked used.
    synced: Option<u64>,
}

/// Which watchers to start and stop ([`Watches::plan`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct WatchPlan<K> {
    /// Start these, with the credential each starts with.
    pub start: Vec<(K, u64)>,
    /// Ask these to stop.
    pub stop: Vec<K>,
}

/// The watchers of the background loop: which run, which wait and why.
/// Pure: every call is given `now`.
#[derive(Debug)]
pub(crate) struct Watches<K> {
    timing: WatchTiming,
    rng: u64,
    entries: HashMap<K, WatchEntry>,
}

impl<K: Clone + Eq + Hash> Watches<K> {
    pub fn new(timing: WatchTiming, seed: u64) -> Self {
        Self {
            timing,
            rng: seed,
            entries: HashMap::new(),
        }
    }

    /// Plans for the accounts that should be watched now (`wanted`, each
    /// with its credential), at most `max` running: running watchers not
    /// wanted any more, or wanted with another credential, are stopped;
    /// waiting ones that are due and whose account synced with that
    /// credential are started. Entries of accounts `known` no longer holds
    /// are forgotten.
    pub fn plan(
        &mut self,
        now: Instant,
        wanted: &[(K, u64)],
        known: impl Fn(&K) -> bool,
        max: usize,
    ) -> WatchPlan<K> {
        let mut plan = WatchPlan {
            start: Vec::new(),
            stop: Vec::new(),
        };
        let wanted_of: HashMap<&K, u64> = wanted.iter().map(|(k, c)| (k, *c)).collect();
        for (key, entry) in &mut self.entries {
            if let WatchState::Running {
                credential,
                stopping,
                ..
            } = &mut entry.state
            {
                if !*stopping && wanted_of.get(key) != Some(credential) {
                    *stopping = true;
                    plan.stop.push(key.clone());
                }
            }
        }
        self.entries
            .retain(|k, e| matches!(e.state, WatchState::Running { .. }) || known(k));
        let mut running = self.running();
        for (key, credential) in wanted {
            if running >= max {
                break;
            }
            let Some(entry) = self.entries.get_mut(key) else {
                continue;
            };
            let may_start = entry.synced == Some(*credential)
                && matches!(entry.state, WatchState::Waiting(at) if at <= now);
            if may_start {
                entry.state = WatchState::Running {
                    credential: *credential,
                    since: now,
                    stopping: false,
                };
                running += 1;
                plan.start.push((key.clone(), *credential));
            }
        }
        plan
    }

    /// Books how the watcher of `key` ended. Returns the credential it
    /// started with when the password was refused (the caller parks the
    /// account with it).
    pub fn finished(&mut self, key: &K, now: Instant, outcome: Watched) -> Option<u64> {
        let timing = self.timing;
        let mut rng = self.rng;
        let entry = self.entries.get_mut(key)?;
        let WatchState::Running {
            credential, since, ..
        } = entry.state
        else {
            return None;
        };
        let mut refused = None;
        entry.state = match outcome {
            Watched::NotOffered | Watched::Restart | Watched::AwaitSync => WatchState::AwaitSync,
            Watched::Stopped => WatchState::Waiting(now),
            Watched::Busy | Watched::Skipped => WatchState::Waiting(
                now + jittered_by(WATCH_BUSY_RETRY, timing.jitter_percent, &mut rng),
            ),
            Watched::PasswordRefused => {
                refused = Some(credential);
                WatchState::AwaitSync
            }
            Watched::Failed => {
                if now.saturating_duration_since(since) >= WATCH_HEALTHY {
                    entry.failures = 0;
                }
                entry.failures = entry.failures.saturating_add(1);
                let factor = 1u32 << entry.failures.saturating_sub(1).min(20);
                let wait = timing.retry.saturating_mul(factor).min(timing.max_backoff);
                WatchState::Waiting(
                    now + jittered_by(wait, timing.jitter_percent, &mut rng)
                        .min(timing.max_backoff),
                )
            }
        };
        if matches!(outcome, Watched::Stopped | Watched::Restart) {
            // Ended on purpose: not a failure.
        } else if outcome != Watched::Failed {
            entry.failures = 0;
        }
        self.rng = rng;
        refused
    }

    /// The account synced with `credential` (in the background, or a sync
    /// the person pressed): its watcher may start with that credential, and
    /// one that waited for a sync may start now.
    pub fn synced(&mut self, key: &K, now: Instant, credential: u64) {
        let entry = self.entries.entry(key.clone()).or_insert(WatchEntry {
            state: WatchState::Waiting(now),
            failures: 0,
            synced: None,
        });
        entry.synced = Some(credential);
        if matches!(entry.state, WatchState::AwaitSync) {
            entry.state = WatchState::Waiting(now);
        }
    }

    /// The earliest time after `now` a waiting watcher may start.
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        self.entries
            .values()
            .filter_map(|e| match e.state {
                WatchState::Waiting(at) if at > now => Some(at),
                _ => None,
            })
            .min()
    }

    /// Watchers running (also those asked to stop).
    pub fn running(&self) -> usize {
        self.entries
            .values()
            .filter(|e| matches!(e.state, WatchState::Running { .. }))
            .count()
    }

    /// Failures in a row of the watcher of `key` (tests).
    #[cfg(test)]
    pub fn failures(&self, key: &K) -> Option<u32> {
        self.entries.get(key).map(|e| e.failures)
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
