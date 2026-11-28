//! Background sync: when each account syncs by itself, shared by the hosts.
//!
//! The engine syncs only when asked. This module decides **when** to ask, the
//! same way for the server (many people) and the desktop app (one person); each
//! host decides **which** accounts take part and **how** one is synced, by
//! implementing [`BackgroundHost`]:
//!
//! - [`BackgroundHost::candidates`] lists the accounts that take part now, each
//!   with a group (at most one sync per group at a time: the server uses the
//!   owner, the desktop one group for everything), whether it may be synced now
//!   (`ready`: false while it has no usable password) and a credential token
//!   that changes when its password changes.
//! - [`BackgroundHost::sync`] syncs one account through the host's own sync
//!   path and says how it went ([`Attempt`]).
//!
//! [`Schedule`] is the pure part: due times, jitter, backoff, parking. It never
//! reads a clock; every call is given `now`, so it is tested with a fake clock.
//! [`BackgroundSync`] is the loop around it: it re-reads the candidates every
//! [`BackgroundSyncConfig::refresh`], starts what is due (at most
//! [`BackgroundSyncConfig::max_parallel`] at once, one per group), sleeps until
//! the next due time, and stops cleanly ([`BackgroundSync::stop`]), ending the
//! syncs it started (dropping a sync is safe: what was synced is kept, as at
//! the engine's time limit).
//!
//! [`SyncSlots`] is the hosts' "one sync at a time per group" mark, shared by
//! syncs a person presses and background syncs, so both hosts treat a press
//! meeting a background sync the same way (see **Sync pressed meanwhile**).
//!
//! # Rules
//!
//! - **Interval**: after a sync, an account is due again after
//!   [`BackgroundSyncConfig::interval`] (default [`DEFAULT_INTERVAL`], 5
//!   minutes), varied by ±[`BackgroundSyncConfig::jitter_percent`] (default
//!   10 %), so accounts drift apart instead of syncing together. A newly seen
//!   account is first due after `first_delay` plus a random part of
//!   `first_spread` (by default anywhere in the first interval).
//! - **Failure**: `n` failures in a row wait `interval × 2ⁿ⁻¹` (the first retry
//!   after one interval, then two, four, ...), at most
//!   [`BackgroundSyncConfig::max_backoff`] (default [`MAX_BACKOFF`], 1 hour);
//!   a success resets it. When an account that had failed syncs again (the
//!   connection came back), the other accounts of its group waiting after
//!   failures (not parked) are tried after
//!   [`BackgroundSyncConfig::busy_retry`] instead of their backoff.
//! - **Busy** (a sync of the account or the person is already running, the
//!   connection limits are reached, or the sync gave way): tried again after
//!   [`BackgroundSyncConfig::busy_retry`] (default 1 minute), without counting
//!   as a failure.
//! - **Refused password**: the account is parked and not tried again until its
//!   credential token changes (its password was changed or stored again), its
//!   host reports it not ready and then ready again, or a sync the person
//!   pressed works ([`ManualSyncs::synced`]).
//! - **Not ready** (no usable password): not tried; it is due again as soon as
//!   it is ready.
//! - **Sync pressed** ([`ManualSyncs::synced`]): a pressed sync that worked
//!   resets the failures, unparks the account and makes it due again only
//!   one interval later, so a background sync does not repeat it at once.
//! - **Gone from the list**: an account missing from the candidates is kept
//!   (not synced) for [`BackgroundSyncConfig::max_backoff`] before it is
//!   forgotten, so one incomplete list never forgets its backoff or parking. A
//!   host that cannot read its candidates says so
//!   ([`CandidatesUnavailable`]): the schedule is then left as it was.
//! - **Sync pressed meanwhile** ([`SyncSlots::sync_pressed`]): a sync the
//!   person presses is never refused or skipped because of background work. A
//!   Sync of the account that is syncing in the background joins it (waits for
//!   it and answers with its result). A Sync of another account or of a folder
//!   makes the background sync give way, waits for the slot (at most
//!   [`GIVE_WAY_WAIT`]), then runs. If a joined sync gave way (or was stopped),
//!   the joined Sync presses again: it takes the slot and runs itself. Presses
//!   take turns: a press meeting another pressed sync (of another account, or
//!   of a folder) waits for it (at most [`QUEUE_WAIT`]), at most
//!   [`MAX_WAITING_PRESSES`] wait per group, and no background sync takes the
//!   slot while a press waits. A press answers "a sync is running" only when a
//!   sync of the same account the person pressed earlier still runs, when
//!   [`MAX_WAITING_PRESSES`] already wait, after [`QUEUE_WAIT`], when a
//!   background sync did not give way within [`GIVE_WAY_WAIT`] (giving way
//!   only drops it, so not in practice), or after [`MAX_JOINS`] background
//!   syncs of the account joined in a row ended without a result.
//! - **Contacts after mail**: after a background mail sync of an account
//!   that worked, the hosts run its contacts sync
//!   ([`crate::OwnerHandle::sync_contacts_in_background`], only when due)
//!   in the same group's slot, taken again with
//!   [`SyncSlots::begin_background_after`] once the mail sync's result is
//!   given to the presses that joined it: never beside the mail sync (both
//!   use the person's connections), and every press, also of the same
//!   account, makes it give way. Its outcome never changes the account's
//!   schedule here (the engine keeps its own waits).
//! - **The person's choice** ([`SyncChoice`], design/mockups/background-sync.html,
//!   view 5): a candidate may carry its own interval
//!   ([`Candidate::interval`]); it can only make syncing **less** frequent than
//!   [`BackgroundSyncConfig::interval`] (the host's own setting), never more.
//!   "Only When I Press Sync" is not a candidate at all (the host leaves the
//!   account out). A changed interval is planned from the last sync: an account
//!   due in 2 minutes of 5 that changes to 15 is due in 12.
//! - **What a window shows** ([`StatusBoard`]): the loop publishes, per
//!   account, whether a background sync of it runs and when it is due next,
//!   for the hosts to answer "is it syncing, and when next".
//! - **Inbox watching** ([`BackgroundHost::watch`], [`crate::watch`]): every
//!   candidate that is ready, not parked and whose last sync worked with its
//!   current credential (and saw `IDLE`) gets one watcher (at most
//!   [`BackgroundSyncConfig::max_watchers`] in all). A change it reports makes
//!   the account due after [`BackgroundSyncConfig::watch_debounce`], never
//!   sooner than [`BackgroundSyncConfig::watch_min_gap`] after its last sync
//!   (background or pressed) or WeMailIt's own last change of its mail ended;
//!   the sync then runs here like any other (same slots, limits and backoff).
//!   Until a background sync that started after the change worked, every sync
//!   that ends makes the account due that gap later again, so no change is
//!   lost. A watcher whose password is refused parks the account exactly like
//!   a sync whose password is refused; one that drops while idling waits
//!   `watch_retry × 2ⁿ⁻¹` (jittered, at most `max_backoff`) before connecting
//!   again; one that failed before reaching IDLE waits for the next sync that
//!   works. Leaving the candidates, being parked, and stopping the loop end the
//!   watcher.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::watch::{WatchControl, WatchStopper, WatchTiming, Watched, Watches};
use crate::{AccountId, AccountSyncReport, AuthDetail, Error, ErrorCode, MailError};

/// How often an account syncs by itself unless the host says otherwise.
pub const DEFAULT_INTERVAL: Duration = Duration::from_mins(5);

/// The longest wait after failures ([`BackgroundSyncConfig::max_backoff`]).
pub const MAX_BACKOFF: Duration = Duration::from_hours(1);

/// How long a busy account waits ([`BackgroundSyncConfig::busy_retry`]).
pub const BUSY_RETRY: Duration = Duration::from_secs(60);

/// The jitter, in percent of each wait ([`BackgroundSyncConfig::jitter_percent`]).
pub const JITTER_PERCENT: u32 = 10;

/// How often the hosts' candidates are read again ([`BackgroundSyncConfig::refresh`]).
pub const REFRESH: Duration = Duration::from_secs(60);

/// The most jitter accepted, in percent.
pub const MAX_JITTER_PERCENT: u32 = 50;

/// How long a pressed sync waits for a background sync to give way its slot
/// ([`SyncSlots::sync_pressed`]). Giving way only drops the background sync,
/// so this is not reached in practice.
pub const GIVE_WAY_WAIT: Duration = Duration::from_secs(10);

/// The most background syncs one pressed sync joins before it answers "a sync
/// is running" (each one that gave way or was stopped lets it try again).
pub const MAX_JOINS: usize = 3;

/// The most presses that wait for one group's slot at a time
/// ([`SyncSlots::press`]); one more is told a sync is running.
pub const MAX_WAITING_PRESSES: usize = 3;

/// How long a press waits behind the group's other pressed syncs in all
/// ([`SyncSlots::press`]): longer than a sync can run (the engine cuts one off
/// after 20 minutes), so one press ahead always ends first.
pub const QUEUE_WAIT: Duration = Duration::from_mins(25);

/// The numbers of background sync (see the module docs for what each does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundSyncConfig {
    /// The wait after a successful sync. Default [`DEFAULT_INTERVAL`].
    pub interval: Duration,
    /// Each wait is varied by up to this many percent either way (0 to
    /// [`MAX_JITTER_PERCENT`]). Default [`JITTER_PERCENT`].
    pub jitter_percent: u32,
    /// The least wait before a newly seen account's first sync. Default 0.
    pub first_delay: Duration,
    /// A newly seen account's first sync is at `first_delay` plus a random part
    /// of this. Default: the interval.
    pub first_spread: Duration,
    /// The wait after a busy attempt. Default [`BUSY_RETRY`].
    pub busy_retry: Duration,
    /// The longest wait after failures, and how long an account missing from
    /// the candidates is remembered. Default [`MAX_BACKOFF`].
    pub max_backoff: Duration,
    /// How often the candidates are read again. Default [`REFRESH`].
    pub refresh: Duration,
    /// Syncs running at once (one per group on top). Default 1.
    pub max_parallel: usize,
    /// Accounts watched with IMAP IDLE at once ([`crate::watch`]); 0 watches
    /// none. Default [`crate::watch::MAX_WATCHERS`].
    pub max_watchers: usize,
    /// The wait after a watcher reported a change before the account's sync
    /// is due. Default [`crate::watch::WATCH_DEBOUNCE`].
    pub watch_debounce: Duration,
    /// The least time between the end of an account's sync (or of WeMailIt's
    /// own change of its mail) and one made due by a change. Default
    /// [`crate::watch::WATCH_MIN_GAP`].
    pub watch_min_gap: Duration,
    /// The wait before a watcher that failed while idling starts again,
    /// doubled per failure in a row up to `max_backoff`. Default
    /// [`crate::watch::WATCH_RETRY`].
    pub watch_retry: Duration,
}

impl Default for BackgroundSyncConfig {
    fn default() -> Self {
        Self::every(DEFAULT_INTERVAL)
    }
}

impl BackgroundSyncConfig {
    /// The defaults with another interval (and a first sync spread over it).
    pub fn every(interval: Duration) -> Self {
        Self {
            interval,
            jitter_percent: JITTER_PERCENT,
            first_delay: Duration::ZERO,
            first_spread: interval,
            busy_retry: BUSY_RETRY,
            max_backoff: MAX_BACKOFF.max(interval),
            refresh: REFRESH,
            max_parallel: 1,
            max_watchers: crate::watch::MAX_WATCHERS,
            watch_debounce: crate::watch::WATCH_DEBOUNCE,
            watch_min_gap: crate::watch::WATCH_MIN_GAP,
            watch_retry: crate::watch::WATCH_RETRY,
        }
    }

    /// Checks the numbers.
    ///
    /// # Errors
    ///
    /// The name of the first number out of range: a zero interval, refresh or
    /// busy wait, a jitter over [`MAX_JITTER_PERCENT`], a longest wait below
    /// the interval, no sync at a time, or no wait before a failed watcher
    /// starts again.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.watch_retry.is_zero() {
            return Err("watch_retry");
        }
        if self.interval.is_zero() {
            return Err("interval");
        }
        if self.jitter_percent > MAX_JITTER_PERCENT {
            return Err("jitter_percent");
        }
        if self.busy_retry.is_zero() {
            return Err("busy_retry");
        }
        if self.max_backoff < self.interval {
            return Err("max_backoff");
        }
        if self.refresh.is_zero() {
            return Err("refresh");
        }
        if self.max_parallel == 0 {
            return Err("max_parallel");
        }
        Ok(())
    }
}

/// How often a person wants their accounts to sync by themselves (Settings →
/// Mail). One choice for all of a person's accounts. The host's own interval
/// ([`BackgroundSyncConfig::interval`]) is the floor: a choice can only make
/// syncing less frequent ([`SyncChoice::interval`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SyncChoice {
    /// Every 5 minutes (the default), or as often as the host when it is set
    /// more frequent.
    #[default]
    Every5,
    /// Every 15 minutes.
    Every15,
    /// Every 30 minutes.
    Every30,
    /// Only when the person presses Sync: no background sync at all.
    Manual,
}

impl SyncChoice {
    /// Every choice, most frequent first.
    pub const ALL: [Self; 4] = [Self::Every5, Self::Every15, Self::Every30, Self::Manual];

    /// The wire name: `every5`, `every15`, `every30` or `manual`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Every5 => "every5",
            Self::Every15 => "every15",
            Self::Every30 => "every30",
            Self::Manual => "manual",
        }
    }

    /// The choice named `name` exactly ([`Self::as_str`]); anything else is
    /// `None`.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == name)
    }

    /// Its own minutes; `None` for [`Self::Manual`].
    pub fn minutes(self) -> Option<u32> {
        match self {
            Self::Every5 => Some(5),
            Self::Every15 => Some(15),
            Self::Every30 => Some(30),
            Self::Manual => None,
        }
    }

    /// How often it syncs under the host's interval `floor`: its own minutes,
    /// but never more often than `floor`; `None` for [`Self::Manual`]. The
    /// default, [`Self::Every5`], is the host's own interval: under a host set
    /// more frequent than 5 minutes it follows the host, so a person who made
    /// no choice syncs as the administrator set.
    pub fn interval(self, floor: Duration) -> Option<Duration> {
        match self {
            Self::Every5 => Some(floor),
            other => other
                .minutes()
                .map(|m| Duration::from_secs(u64::from(m) * 60).max(floor)),
        }
    }

    /// The choices to offer under the host's interval `floor`, with how often
    /// each syncs: one per distinct interval (when several give the same one,
    /// the one with the most minutes of its own stands for them), most frequent
    /// first, then [`Self::Manual`]. Under a 5-minute floor, all four.
    pub fn offered(floor: Duration) -> Vec<(Self, Option<Duration>)> {
        let mut out: Vec<(Self, Option<Duration>)> = Vec::new();
        for choice in Self::ALL {
            let interval = choice.interval(floor);
            match out
                .iter_mut()
                .find(|(_, i)| interval.is_some() && *i == interval)
            {
                Some(slot) => slot.0 = choice,
                None => out.push((choice, interval)),
            }
        }
        out
    }

    /// The offered choice ([`Self::offered`]) that stands for this one under
    /// `floor`: the one that syncs as often.
    #[must_use]
    pub fn shown(self, floor: Duration) -> Self {
        let interval = self.interval(floor);
        Self::offered(floor)
            .into_iter()
            .find(|(_, i)| *i == interval)
            .map_or(self, |(c, _)| c)
    }
}

/// An account that takes part in background sync now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate<K> {
    /// The host's key for the account.
    pub key: K,
    /// At most one sync per group runs at a time (the server: the owner).
    pub group: String,
    /// Whether it may be synced now (false: no usable password).
    pub ready: bool,
    /// Changes when the account's password changes; a parked account is tried
    /// again when it does.
    pub credential: u64,
    /// Its own wait after a successful sync (the person's [`SyncChoice`]):
    /// used only when longer than [`BackgroundSyncConfig::interval`], so it can
    /// only make syncing less frequent. `None`: the config's.
    pub interval: Option<Duration>,
}

/// What a window can show about one account ([`StatusBoard`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStatus {
    /// A background sync of it runs now.
    pub running: bool,
    /// When its next background sync is due; `None` while one runs, or while
    /// it is not synced by itself (parked, not ready, missing from the list).
    pub next: Option<Instant>,
    /// Its last background sync failed (it waits longer before the next
    /// try); cleared when one works.
    pub failing: bool,
    /// The mail server refused its password: not synced by itself until the
    /// password changes.
    pub password_refused: bool,
}

/// Several accounts' [`KeyStatus`] summed up ([`StatusBoard::summary`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupStatus {
    /// A background sync of one of them runs now.
    pub running: bool,
    /// The earliest next background sync of them, if any.
    pub next: Option<Instant>,
}

/// What background sync publishes for the hosts' windows: per account,
/// whether a background sync of it runs and when it is due next. Updated by
/// the loop on every turn; emptied when it stops. Cheap to clone.
#[derive(Debug)]
pub struct StatusBoard<K> {
    inner: Arc<Mutex<HashMap<K, KeyStatus>>>,
}

impl<K> Clone for StatusBoard<K> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<K: Clone + Eq + Hash> Default for StatusBoard<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Eq + Hash> StatusBoard<K> {
    /// An empty board.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<K, KeyStatus>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is published for `key`.
    pub fn get(&self, key: &K) -> Option<KeyStatus> {
        self.lock().get(key).copied()
    }

    /// The accounts `include` picks, summed up.
    pub fn summary(&self, include: impl Fn(&K) -> bool) -> GroupStatus {
        let board = self.lock();
        let mut out = GroupStatus::default();
        for status in board.iter().filter(|(k, _)| include(k)).map(|(_, s)| s) {
            out.running |= status.running;
            if let Some(next) = status.next {
                out.next = Some(out.next.map_or(next, |n: Instant| n.min(next)));
            }
        }
        out
    }

    /// What is published for the accounts `include` picks, each with its key.
    pub fn select(&self, include: impl Fn(&K) -> bool) -> Vec<(K, KeyStatus)> {
        self.lock()
            .iter()
            .filter(|(k, _)| include(k))
            .map(|(k, s)| (k.clone(), *s))
            .collect()
    }

    fn publish(&self, snapshot: HashMap<K, KeyStatus>) {
        *self.lock() = snapshot;
    }
}

/// A host could not read its candidates now (a database error): the schedule
/// is left as it was until the next refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidatesUnavailable;

/// How one background sync went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// It synced.
    Synced,
    /// It failed (connection, time limit, server): backoff.
    Failed,
    /// It could not run now (already syncing, limits, gave way): soon again.
    Busy,
    /// The mail server refused the password: parked until it changes.
    PasswordRefused,
    /// It no longer takes part (removed, signed out meanwhile, no password):
    /// the next interval, without counting as a failure.
    Skipped,
}

impl Attempt {
    /// A short name for the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Synced => "synced",
            Self::Failed => "failed",
            Self::Busy => "busy",
            Self::PasswordRefused => "password_refused",
            Self::Skipped => "skipped",
        }
    }

    /// How an account sync with `result` went: busy (also when it gave way),
    /// skipped for an account that is gone or has no stored password, a
    /// refused password for any other refused sign-in, failed otherwise.
    pub fn of(result: &SyncResult) -> Self {
        match result {
            Ok(_) => Self::Synced,
            Err(e) => Self::of_error(e),
        }
    }

    /// How an account sync (or a watcher, [`crate::watch::Watched::of`])
    /// that failed with `e` went: as [`Self::of`].
    pub fn of_error(e: &MailError) -> Self {
        match e.code {
            ErrorCode::Busy => Self::Busy,
            ErrorCode::NotFound => Self::Skipped,
            ErrorCode::AuthenticationFailed if e.auth == Some(AuthDetail::NoSavedPassword) => {
                Self::Skipped
            }
            ErrorCode::AuthenticationFailed => Self::PasswordRefused,
            _ => Self::Failed,
        }
    }
}

/// What the schedule holds for one account ([`Schedule::state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // a read-only snapshot, one flag per fact
pub struct EntryState {
    /// When it is due.
    pub due: Instant,
    /// Failures in a row.
    pub failures: u32,
    /// Parked after a refused password.
    pub parked: bool,
    /// A sync of it runs.
    pub running: bool,
    /// The host says it may be synced.
    pub ready: bool,
    /// Missing from the last candidates (kept, not synced).
    pub absent: bool,
}

#[derive(Debug)]
struct Entry {
    due: Instant,
    failures: u32,
    /// The credential token that was refused.
    parked: Option<u64>,
    ready: bool,
    credential: u64,
    group: String,
    /// Since when it is missing from the candidates.
    absent_since: Option<Instant>,
    /// Its wait after a successful sync: the config's interval, or the
    /// candidate's own when longer.
    interval: Duration,
    /// When its last sync (background or pressed) ended.
    last_end: Option<Instant>,
    /// When a watcher last reported a change, until a background sync that
    /// started after it worked.
    change: Option<Instant>,
}

impl Entry {
    /// Whether it may be started (when due and its group is free).
    fn startable(&self) -> bool {
        self.ready && self.parked.is_none() && self.absent_since.is_none()
    }
}

/// A sync the loop started.
#[derive(Debug)]
struct Started {
    group: String,
    /// The credential token it started with (parked with this if refused).
    credential: u64,
    /// When it started.
    at: Instant,
}

/// Due times of the accounts taking part (see the module docs). Pure: every
/// call is given `now`.
#[derive(Debug)]
pub struct Schedule<K> {
    config: BackgroundSyncConfig,
    rng: u64,
    entries: HashMap<K, Entry>,
    /// Running syncs (also of accounts that left meanwhile).
    running: HashMap<K, Started>,
}

impl<K: Clone + Eq + Hash> Schedule<K> {
    /// An empty schedule; `seed` makes the jitter repeatable.
    pub fn new(config: BackgroundSyncConfig, seed: u64) -> Self {
        Self {
            config,
            rng: seed,
            entries: HashMap::new(),
            running: HashMap::new(),
        }
    }

    /// The numbers.
    pub fn config(&self) -> &BackgroundSyncConfig {
        &self.config
    }

    /// Takes the current candidates: new ones get their first due time, those
    /// missing for [`BackgroundSyncConfig::max_backoff`] are forgotten (until
    /// then they are kept and not synced), and a parked one whose credential
    /// changed, or that turned ready again, is due at once with its failures
    /// reset.
    pub fn update(&mut self, now: Instant, candidates: impl IntoIterator<Item = Candidate<K>>) {
        let mut seen = HashSet::new();
        for c in candidates {
            seen.insert(c.key.clone());
            let interval = self.interval_of(c.interval);
            if let Some(entry) = self.entries.get_mut(&c.key) {
                let unpark = entry.parked.is_some_and(|refused| refused != c.credential)
                    || (entry.parked.is_some() && !entry.ready && c.ready);
                if unpark {
                    entry.parked = None;
                    entry.failures = 0;
                    entry.due = now;
                }
                if entry.interval != interval {
                    // Planned from the last sync: the part of the old wait that
                    // has passed counts towards the new one. Waits after
                    // failures keep their backoff.
                    if entry.failures == 0 && !self.running.contains_key(&c.key) {
                        let left = entry.due.saturating_duration_since(now);
                        let passed = entry.interval.saturating_sub(left);
                        entry.due = now + interval.saturating_sub(passed);
                    }
                    entry.interval = interval;
                }
                entry.ready = c.ready;
                entry.credential = c.credential;
                entry.group = c.group;
                entry.absent_since = None;
            } else {
                let spread = self.random_below(self.config.first_spread);
                let due = now + self.config.first_delay + spread;
                self.entries.insert(
                    c.key,
                    Entry {
                        due,
                        failures: 0,
                        parked: None,
                        ready: c.ready,
                        credential: c.credential,
                        group: c.group,
                        absent_since: None,
                        interval,
                        last_end: None,
                        change: None,
                    },
                );
            }
        }
        let keep = self.config.max_backoff;
        self.entries.retain(|k, e| {
            if seen.contains(k) {
                return true;
            }
            let since = *e.absent_since.get_or_insert(now);
            now.saturating_duration_since(since) < keep
        });
    }

    /// The accounts to sync now, earliest due first, marked as running: ready,
    /// listed, not parked, due, at most `max_parallel` running in all and one
    /// per group.
    pub fn take_due(&mut self, now: Instant) -> Vec<K> {
        let mut due: Vec<(Instant, K)> = self
            .entries
            .iter()
            .filter(|(k, e)| e.startable() && e.due <= now && !self.running.contains_key(*k))
            .map(|(k, e)| (e.due, k.clone()))
            .collect();
        due.sort_by_key(|(at, _)| *at);
        let mut taken = Vec::new();
        for (_, key) in due {
            if self.running.len() >= self.config.max_parallel {
                break;
            }
            let entry = &self.entries[&key];
            if self.running.values().any(|r| r.group == entry.group) {
                continue;
            }
            let started = Started {
                group: entry.group.clone(),
                credential: entry.credential,
                at: now,
            };
            self.running.insert(key.clone(), started);
            taken.push(key);
        }
        taken
    }

    /// Records how the sync of `key` went and sets its next due time. A refused
    /// password parks the credential the sync started with.
    pub fn finish(&mut self, key: &K, now: Instant, attempt: Attempt) {
        let started = self.running.remove(key);
        let busy = self.config.busy_retry;
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        let interval = entry.interval;
        let cap = self.config.max_backoff.max(interval);
        let failures = entry.failures;
        let started_at = started.as_ref().map(|s| s.at);
        let credential = started.map_or(entry.credential, |s| s.credential);
        let (wait, failures) = match attempt {
            Attempt::Synced => (self.jittered(interval), 0),
            Attempt::Skipped => (self.jittered(interval), failures),
            Attempt::Busy => (self.jittered(busy), failures),
            Attempt::Failed | Attempt::PasswordRefused => {
                let failures = failures.saturating_add(1);
                (
                    self.jittered(self.backoff(interval, failures)).min(cap),
                    failures,
                )
            }
        };
        let min_gap = self.config.watch_min_gap;
        let mut group = None;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.due = now + wait;
            if attempt == Attempt::Synced && entry.failures > 0 {
                group = Some(entry.group.clone());
            }
            entry.failures = failures;
            if attempt == Attempt::PasswordRefused {
                entry.parked = Some(credential);
            }
            entry.last_end = Some(now);
            if let Some(change) = entry.change {
                if attempt == Attempt::Synced && started_at.is_some_and(|at| at >= change) {
                    // Started after the change: it read what changed.
                    entry.change = None;
                } else if matches!(attempt, Attempt::Synced | Attempt::Busy) {
                    // Reported while it synced (it may have read the Inbox
                    // before), or it gave way: once more, after the gap. A
                    // failure keeps its backoff; the change stays noted.
                    entry.due = entry.due.min(now + min_gap);
                }
            }
        }
        if let Some(group) = group {
            self.bring_forward(key, &group, now);
        }
    }

    /// An account of `group` that had failed synced again (the connection is
    /// back, for example after a long time offline): the group's other
    /// accounts that wait after failures (not parked, not running) are due
    /// after [`BackgroundSyncConfig::busy_retry`] instead of their backoff.
    /// Their failures are kept, so one that fails again backs off further.
    fn bring_forward(&mut self, synced: &K, group: &str, now: Instant) {
        let keys: Vec<K> = self
            .entries
            .iter()
            .filter(|(k, e)| {
                *k != synced
                    && e.group == group
                    && e.failures > 0
                    && e.parked.is_none()
                    && !self.running.contains_key(*k)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            let soon = now + self.jittered(self.config.busy_retry);
            if let Some(e) = self.entries.get_mut(&k) {
                e.due = e.due.min(soon);
            }
        }
    }

    /// A sync of `key` the person pressed worked: failures reset, unparked,
    /// and (unless a background sync of it runs, which sets its own time) due
    /// again one interval from now, or, while a change a watcher reported is
    /// not yet covered by a background sync (it may have come after the
    /// pressed sync read the Inbox), [`BackgroundSyncConfig::watch_min_gap`]
    /// from now.
    pub fn manual_synced(&mut self, key: &K, now: Instant) {
        let running = self.running.contains_key(key);
        let Some(interval) = self.entries.get(key).map(|e| e.interval) else {
            return;
        };
        let wait = self.jittered(interval);
        let gap = self.config.watch_min_gap;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.failures = 0;
            entry.parked = None;
            entry.last_end = Some(now);
            if !running {
                entry.due = now + wait;
                if entry.change.is_some() {
                    entry.due = entry.due.min(now + gap);
                }
            }
        }
    }

    /// A watcher reported a change of `key`'s Inbox ([`crate::watch`]);
    /// `own` is when WeMailIt itself last changed the account's mail on the
    /// server, if it did. The change is noted until a background sync that
    /// started after it worked. Its sync is due after
    /// [`BackgroundSyncConfig::watch_debounce`], but never sooner than
    /// [`BackgroundSyncConfig::watch_min_gap`] after its last sync or `own`
    /// ended, and never later than it was due anyway. While it syncs, it is
    /// due that gap after the sync instead. An account that is not startable
    /// (parked, not ready, missing) or waits after failures keeps its wait:
    /// a change never bypasses the backoff.
    pub fn changed(&mut self, key: &K, now: Instant, own: Option<Instant>) {
        let running = self.running.contains_key(key);
        let (debounce, gap) = (self.config.watch_debounce, self.config.watch_min_gap);
        let Some(entry) = self.entries.get_mut(key) else {
            return;
        };
        // The latest: covered only by a sync that started after it.
        entry.change = Some(now);
        if running || !entry.startable() || entry.failures > 0 {
            return;
        }
        let mut at = now + debounce;
        if let Some(quiet) = entry.last_end.max(own) {
            at = at.max(quiet + gap);
        }
        entry.due = entry.due.min(at);
    }

    /// The credential `key` is synced with now: the one its running
    /// background sync started with, else the candidate's.
    pub fn credential_of(&self, key: &K) -> Option<u64> {
        self.running
            .get(key)
            .map(|s| s.credential)
            .or_else(|| self.entries.get(key).map(|e| e.credential))
    }

    /// The watcher of `key`, started with `credential`, met a refused
    /// password: parked as after a background sync whose password was
    /// refused ([`Attempt::PasswordRefused`]), unless the credential changed
    /// since (a new password was stored meanwhile) or a sync of it runs
    /// (which books its own result).
    pub fn refused_while_watching(&mut self, key: &K, now: Instant, credential: u64) {
        if self.running.contains_key(key) {
            return;
        }
        let Some(entry) = self.entries.get(key) else {
            return;
        };
        if entry.credential != credential || entry.parked.is_some() {
            return;
        }
        let (interval, failures) = (entry.interval, entry.failures.saturating_add(1));
        let cap = self.config.max_backoff.max(interval);
        let wait = self.jittered(self.backoff(interval, failures)).min(cap);
        if let Some(entry) = self.entries.get_mut(key) {
            entry.failures = failures;
            entry.parked = Some(credential);
            entry.due = now + wait;
        }
    }

    /// The accounts a watcher may watch now, each with its credential: those
    /// that may be synced (ready, listed, not parked).
    pub fn watchable(&self) -> Vec<(K, u64)> {
        self.entries
            .iter()
            .filter(|(_, e)| e.startable())
            .map(|(k, e)| (k.clone(), e.credential))
            .collect()
    }

    /// Whether `key` is held (also while missing from the candidates).
    pub fn holds(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    /// When the next account can be started, if any: the earliest due time of
    /// the startable accounts that are not running and whose group is free;
    /// `None` while `max_parallel` syncs run (a finishing one wakes the loop)
    /// or nothing waits.
    pub fn next_wake(&self) -> Option<Instant> {
        if self.running.len() >= self.config.max_parallel {
            return None;
        }
        self.entries
            .iter()
            .filter(|(k, e)| {
                e.startable()
                    && !self.running.contains_key(*k)
                    && !self.running.values().any(|r| r.group == e.group)
            })
            .map(|(_, e)| e.due)
            .min()
    }

    /// What is held for `key`.
    pub fn state(&self, key: &K) -> Option<EntryState> {
        self.entries.get(key).map(|e| EntryState {
            due: e.due,
            failures: e.failures,
            parked: e.parked.is_some(),
            running: self.running.contains_key(key),
            ready: e.ready,
            absent: e.absent_since.is_some(),
        })
    }

    /// Accounts held (also those missing from the last candidates).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether none is held.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Syncs running.
    pub fn running(&self) -> usize {
        self.running.len()
    }

    /// What a window shows of each account ([`StatusBoard`]).
    pub fn snapshot(&self) -> HashMap<K, KeyStatus> {
        self.entries
            .iter()
            .map(|(k, e)| {
                let running = self.running.contains_key(k);
                let status = KeyStatus {
                    running,
                    next: (e.startable() && !running).then_some(e.due),
                    failing: e.failures > 0 && e.parked.is_none(),
                    password_refused: e.parked.is_some(),
                };
                (k.clone(), status)
            })
            .collect()
    }

    /// The wait after a successful sync of `key` (its own interval, or the
    /// config's).
    pub fn interval(&self, key: &K) -> Option<Duration> {
        self.entries.get(key).map(|e| e.interval)
    }

    /// The config's interval, or `own` when longer.
    fn interval_of(&self, own: Option<Duration>) -> Duration {
        own.map_or(self.config.interval, |own| own.max(self.config.interval))
    }

    /// The wait after `failures` failures in a row of an account synced every
    /// `interval`: interval × 2ⁿ⁻¹, at most the longest wait (or the interval,
    /// when that is longer).
    fn backoff(&self, interval: Duration, failures: u32) -> Duration {
        let factor = 1u32 << failures.saturating_sub(1).min(20);
        interval
            .saturating_mul(factor)
            .min(self.config.max_backoff.max(interval))
    }

    /// `base` varied by up to ±`jitter_percent`.
    fn jittered(&mut self, base: Duration) -> Duration {
        jittered_by(base, self.config.jitter_percent, &mut self.rng)
    }

    /// A random duration in `0..limit` (zero for a zero limit).
    fn random_below(&mut self, limit: Duration) -> Duration {
        let ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
        if ms == 0 {
            return Duration::ZERO;
        }
        Duration::from_millis(split_mix(&mut self.rng) % ms)
    }
}

/// `base` varied by up to ±`percent`, drawing from `rng` ([`split_mix`]).
pub(crate) fn jittered_by(base: Duration, percent: u32, rng: &mut u64) -> Duration {
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    let span = base_ms / 100 * u64::from(percent) + base_ms % 100 * u64::from(percent) / 100;
    if span == 0 {
        return base;
    }
    let offset = split_mix(rng) % (span.saturating_mul(2).saturating_add(1));
    Duration::from_millis(base_ms.saturating_sub(span).saturating_add(offset))
}

/// `SplitMix64`: small, fast and good enough to spread syncs apart.
fn split_mix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What a host gives background sync (see the module docs).
pub trait BackgroundHost: Send + Sync + 'static {
    /// The host's key for an account.
    type Key: Clone + Eq + Hash + Send + Sync + 'static;

    /// The accounts taking part now.
    ///
    /// # Errors
    ///
    /// [`CandidatesUnavailable`] when they cannot be read now (the schedule
    /// is then left as it was).
    fn candidates(
        &self,
    ) -> impl Future<Output = Result<Vec<Candidate<Self::Key>>, CandidatesUnavailable>> + Send;

    /// Syncs one account through the host's own sync path. The loop logs one
    /// `debug` line per sync; [`BackgroundSlot::finish`] logs a failure.
    fn sync(&self, key: Self::Key) -> impl Future<Output = Attempt> + Send;

    /// Watches one account's Inbox for changes ([`crate::watch`]) until
    /// `control` says stop, through
    /// [`crate::OwnerHandle::watch_inbox`] after the host's own checks
    /// (as for [`Self::sync`]); a refused password is recorded as the host
    /// records one of a background sync. The default watches nothing.
    fn watch(
        &self,
        key: Self::Key,
        control: crate::watch::WatchControl,
    ) -> impl Future<Output = crate::watch::Watched> + Send {
        drop((key, control));
        std::future::ready(crate::watch::Watched::NotOffered)
    }
}

// ---------------------------------------------------------------------------
// Sync slots: one sync at a time per group, shared by pressed and background
// syncs
// ---------------------------------------------------------------------------

/// The result of an account sync, as the hosts share it.
pub type SyncResult = Result<AccountSyncReport, MailError>;

/// What a background sync shares with the presses that join it: its
/// [`SyncResult`], with whatever else the host needs to answer a press.
pub trait SharedResult: Clone + Send + Sync + 'static {
    /// The account sync's result.
    fn sync_result(&self) -> &SyncResult;
}

impl SharedResult for SyncResult {
    fn sync_result(&self) -> &SyncResult {
        self
    }
}

/// A published time (a [`KeyStatus::next`] or [`GroupStatus::next`]) as Unix
/// seconds for a status answer: `now` is the Unix time at `instant_now`.
/// `None` unless it is in the future: a due time that has passed (the account
/// waits for another sync of the person to end) is not answered at all, so a
/// status never tells when other syncs run. Rounded up, so a time in the
/// future is always after `now`.
#[must_use]
pub fn unix_if_future(instant: Instant, instant_now: Instant, now: i64) -> Option<i64> {
    (instant > instant_now).then(|| {
        let wait = instant.saturating_duration_since(instant_now);
        let secs = wait
            .as_secs()
            .saturating_add(u64::from(wait.subsec_nanos() > 0));
        now.saturating_add(i64::try_from(secs).unwrap_or(i64::MAX))
    })
}

/// The error of a background sync that gave way ([`ErrorCode::Busy`]), for a
/// host whose sync was ended by [`BackgroundSlot::until_give_way`].
pub fn gave_way_error() -> MailError {
    MailError::from_internal(
        &Error::Busy("the background sync gave way to a sync that was asked for".into()),
        false,
    )
}

/// A sync of the same account the person pressed runs in the group (or a
/// background sync did not give way in time, or [`MAX_JOINS`] was reached):
/// the press is told a sync is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncRunning;

/// What runs in a group's slot.
enum Running<R> {
    /// A sync the person pressed, of `account` (`None`: of a folder).
    Pressed { account: Option<AccountId> },
    /// A background sync of `account`.
    Background {
        account: AccountId,
        result: Joinable<R>,
        give_way: watch::Sender<bool>,
        /// A press of the same account joins it (a mail sync); otherwise
        /// (work after the mail sync, such as contacts) it gives way to
        /// every press.
        joinable: bool,
    },
}

struct Groups<G, R> {
    /// What runs, per group.
    running: HashMap<G, Running<R>>,
    /// Presses waiting for each group's slot: a background sync does not take
    /// a slot while one waits.
    waiting: HashMap<G, Waiters>,
}

/// The presses waiting for one group's slot.
struct Waiters {
    count: usize,
    /// Notified when the group's slot is let go.
    released: Arc<Notify>,
}

struct SlotsInner<G, R> {
    groups: Mutex<Groups<G, R>>,
}

/// A press counted as waiting for its group's slot while this lives.
struct Waiting<'a, G: Clone + Eq + Hash, R> {
    slots: &'a SyncSlots<G, R>,
    group: G,
    released: Arc<Notify>,
}

impl<G: Clone + Eq + Hash, R> Drop for Waiting<'_, G, R> {
    fn drop(&mut self) {
        let mut groups = self
            .slots
            .inner
            .groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(w) = groups.waiting.get_mut(&self.group) {
            w.count = w.count.saturating_sub(1);
            if w.count == 0 {
                groups.waiting.remove(&self.group);
            }
        }
    }
}

/// The hosts' "one sync at a time per group" mark (the server: per person;
/// the desktop: one group), for pressed and background syncs. Cheap to clone.
pub struct SyncSlots<G, R = SyncResult> {
    inner: Arc<SlotsInner<G, R>>,
}

impl<G, R> Clone for SyncSlots<G, R> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<G, R> std::fmt::Debug for SyncSlots<G, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncSlots").finish_non_exhaustive()
    }
}

impl<G: Clone + Eq + Hash, R: SharedResult> Default for SyncSlots<G, R> {
    fn default() -> Self {
        Self::new()
    }
}

/// How a pressed sync goes on ([`SyncSlots::press`]).
pub enum Pressed<G: Clone + Eq + Hash, R> {
    /// It runs; the slot is held until this is dropped.
    Run(SyncSlot<G, R>),
    /// A background sync of the same account runs: wait for its result.
    Join(Join<R>),
}

/// How a pressed sync ended ([`SyncSlots::sync_pressed`]).
#[derive(Debug)]
pub enum PressedSync<T, R> {
    /// It ran itself, with this outcome.
    Ran(T),
    /// It joined a background sync of the account, which ended with this.
    Joined(R),
}

impl<G: Clone + Eq + Hash, R: SharedResult> SyncSlots<G, R> {
    /// No sync runs.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SlotsInner {
                groups: Mutex::new(Groups {
                    running: HashMap::new(),
                    waiting: HashMap::new(),
                }),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Groups<G, R>> {
        self.inner
            .groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a press as waiting for the slot of `group` until it is dropped;
    /// `None` when [`MAX_WAITING_PRESSES`] already wait.
    fn waiting(&self, group: &G) -> Option<Waiting<'_, G, R>> {
        let mut groups = self.lock();
        let w = groups
            .waiting
            .entry(group.clone())
            .or_insert_with(|| Waiters {
                count: 0,
                released: Arc::new(Notify::new()),
            });
        if w.count >= MAX_WAITING_PRESSES {
            return None;
        }
        w.count += 1;
        Some(Waiting {
            slots: self,
            group: group.clone(),
            released: w.released.clone(),
        })
    }

    fn slot(&self, group: &G) -> SyncSlot<G, R> {
        SyncSlot {
            slots: self.clone(),
            group: Some(group.clone()),
        }
    }

    /// The slot of `group` for a pressed sync (of `account`, or of a folder
    /// for `None`): free, it is taken; a background sync of the same account
    /// is joined; a background sync of anything else is asked to give way and
    /// the slot is waited for, at most `wait`; a pressed sync of anything else
    /// is waited for, at most [`QUEUE_WAIT`] in all (presses take turns). At
    /// most [`MAX_WAITING_PRESSES`] presses wait per group, and while one
    /// waits no background sync takes the slot.
    ///
    /// # Errors
    ///
    /// [`SyncRunning`] while a pressed sync of the same account runs in the
    /// group, when [`MAX_WAITING_PRESSES`] already wait, when a background
    /// sync did not give way within `wait`, or after [`QUEUE_WAIT`] behind
    /// other presses.
    pub async fn press(
        &self,
        group: &G,
        account: Option<AccountId>,
        wait: Duration,
    ) -> Result<Pressed<G, R>, SyncRunning> {
        let waiting = self.waiting(group).ok_or(SyncRunning)?;
        // Set while a background sync is asked to give way.
        let mut give_way_by: Option<Instant> = None;
        // Set once this waits behind another press.
        let mut queued_by: Option<Instant> = None;
        loop {
            // Enabled before the slot is looked at: a release after that is
            // seen.
            let released = waiting.released.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            let deadline = {
                let mut groups = self.lock();
                match groups.running.get(group) {
                    None => {
                        groups
                            .running
                            .insert(group.clone(), Running::Pressed { account });
                        return Ok(Pressed::Run(self.slot(group)));
                    }
                    Some(Running::Background {
                        account: syncing,
                        result,
                        joinable: true,
                        ..
                    }) if Some(*syncing) == account => {
                        return Ok(Pressed::Join(result.join()));
                    }
                    Some(Running::Background { give_way, .. }) => {
                        give_way.send_replace(true);
                        *give_way_by.get_or_insert_with(|| Instant::now() + wait)
                    }
                    Some(Running::Pressed { account: running })
                        if account.is_some() && *running == account =>
                    {
                        return Err(SyncRunning);
                    }
                    // Another press: its turn first.
                    Some(Running::Pressed { .. }) => {
                        give_way_by = None;
                        *queued_by.get_or_insert_with(|| Instant::now() + QUEUE_WAIT)
                    }
                }
            };
            if tokio::time::timeout_at(deadline, released).await.is_err() {
                return Err(SyncRunning);
            }
        }
    }

    /// A sync the person pressed, of `account` (`None`: of a folder) in
    /// `group`: [`Self::press`] with [`GIVE_WAY_WAIT`]; `run` runs it in the
    /// slot when it gets one. A joined background sync that gave way or was
    /// stopped (it let go of its slot first) lets this press again: it takes
    /// the slot, or waits its turn behind a press that came meanwhile. A
    /// background sync of the account joined again counts: after
    /// [`MAX_JOINS`] joins it stops.
    ///
    /// # Errors
    ///
    /// [`SyncRunning`] as [`Self::press`], or after [`MAX_JOINS`] joins.
    pub async fn sync_pressed<T, F, Fut>(
        &self,
        group: &G,
        account: Option<AccountId>,
        run: F,
    ) -> Result<PressedSync<T, R>, SyncRunning>
    where
        F: FnOnce(SyncSlot<G, R>) -> Fut,
        Fut: Future<Output = T>,
    {
        let mut joins = 0;
        loop {
            match self.press(group, account, GIVE_WAY_WAIT).await? {
                Pressed::Run(slot) => return Ok(PressedSync::Ran(run(slot).await)),
                Pressed::Join(join) => match join.wait().await {
                    Some(shared)
                        if shared
                            .sync_result()
                            .as_ref()
                            .err()
                            .is_none_or(|e| e.code != ErrorCode::Busy) =>
                    {
                        return Ok(PressedSync::Joined(shared));
                    }
                    // It gave way or was stopped: take the slot.
                    _ => {}
                },
            }
            joins += 1;
            if joins >= MAX_JOINS {
                return Err(SyncRunning);
            }
        }
    }

    /// The slot of `group` for a background sync of `account`, if free and
    /// no press waits for it.
    pub fn begin_background(&self, group: &G, account: AccountId) -> Option<BackgroundSlot<G, R>> {
        self.begin(group, account, true)
    }

    /// The slot of `group` for background work that follows a background
    /// mail sync of `account` (its contacts sync), if free and no press
    /// waits for it. Unlike [`Self::begin_background`], a press of the same
    /// account does not join it: every press makes it give way, so a Sync
    /// pressed never waits for anything but mail. Let the slot go by
    /// dropping it (nothing is shared with presses).
    pub fn begin_background_after(
        &self,
        group: &G,
        account: AccountId,
    ) -> Option<BackgroundSlot<G, R>> {
        self.begin(group, account, false)
    }

    fn begin(&self, group: &G, account: AccountId, joinable: bool) -> Option<BackgroundSlot<G, R>> {
        let mut groups = self.lock();
        if groups.running.contains_key(group) || groups.waiting.contains_key(group) {
            return None;
        }
        let result = Joinable::new();
        let (give_way, asked) = watch::channel(false);
        groups.running.insert(
            group.clone(),
            Running::Background {
                account,
                result: result.share(),
                give_way,
                joinable,
            },
        );
        drop(groups);
        Some(BackgroundSlot {
            slot: self.slot(group),
            result,
            asked,
            account,
        })
    }

    /// Asks the background sync of `group`, if one runs, to stop now (it
    /// ends as busy and is tried again later): for a person who signed out or
    /// was disabled meanwhile.
    pub fn stop_background(&self, group: &G) {
        if let Some(Running::Background { give_way, .. }) = self.lock().running.get(group) {
            give_way.send_replace(true);
        }
    }

    /// How many presses wait for the background sync of `group` now (tests).
    pub fn joined(&self, group: &G) -> usize {
        match self.lock().running.get(group) {
            Some(Running::Background { result, .. }) => result.waiting(),
            _ => 0,
        }
    }

    /// How many presses wait for the slot of `group` now (tests).
    pub fn waiting_presses(&self, group: &G) -> usize {
        self.lock().waiting.get(group).map_or(0, |w| w.count)
    }

    /// Whether a sync runs in `group`.
    pub fn is_running(&self, group: &G) -> bool {
        self.lock().running.contains_key(group)
    }
}

/// A taken slot of [`SyncSlots`]; lets it go when dropped.
pub struct SyncSlot<G: Clone + Eq + Hash, R> {
    slots: SyncSlots<G, R>,
    group: Option<G>,
}

impl<G: Clone + Eq + Hash, R> std::fmt::Debug for SyncSlot<G, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncSlot").finish_non_exhaustive()
    }
}

impl<G: Clone + Eq + Hash, R> Drop for SyncSlot<G, R> {
    fn drop(&mut self) {
        if let Some(group) = self.group.take() {
            let mut groups = self
                .slots
                .inner
                .groups
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            groups.running.remove(&group);
            // Wakes only this group's waiting presses.
            if let Some(w) = groups.waiting.get(&group) {
                w.released.notify_waiters();
            }
        }
    }
}

/// The slot of a background sync ([`SyncSlots::begin_background`]): shares
/// its result with the presses that join it, and is told to give way.
pub struct BackgroundSlot<G: Clone + Eq + Hash, R: Clone> {
    slot: SyncSlot<G, R>,
    result: Joinable<R>,
    /// True once the slot is asked to give way.
    asked: watch::Receiver<bool>,
    account: AccountId,
}

impl<G: Clone + Eq + Hash, R: Clone> std::fmt::Debug for BackgroundSlot<G, R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundSlot")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl<G: Clone + Eq + Hash, R: SharedResult> BackgroundSlot<G, R> {
    /// Runs `work` (the engine's sync), or ends it as soon as a press asks this
    /// to give way or [`SyncSlots::stop_background`] is called: `None` then
    /// (dropping the engine's sync keeps what it synced).
    pub async fn until_give_way<F: Future>(&self, work: F) -> Option<F::Output> {
        let mut asked_rx = self.asked.clone();
        let asked = async move {
            if asked_rx.wait_for(|asked| *asked).await.is_err() {
                // Never: the sender lives in the map while this slot does.
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            out = work => Some(out),
            () = asked => None,
        }
    }

    /// Lets go of the slot, then gives `result` to the presses that joined
    /// (so one whose background sync gave way can take the slot), and says
    /// how it went ([`Attempt::of`]), logging a failure by its code.
    pub fn finish(self, result: R) -> Attempt {
        let Self {
            slot,
            result: shared,
            account,
            ..
        } = self;
        let attempt = Attempt::of(result.sync_result());
        drop(slot);
        let code = result.sync_result().as_ref().err().map(|e| e.code);
        shared.finish(result);
        match (attempt, code) {
            (Attempt::PasswordRefused, Some(code)) => tracing::warn!(
                account = account.0,
                code = code.as_str(),
                "background sync: the mail server refused the stored password"
            ),
            (Attempt::Failed, Some(code)) => tracing::warn!(
                account = account.0,
                code = code.as_str(),
                "background sync failed"
            ),
            _ => {}
        }
        attempt
    }
}

/// The result of a running background sync, for the presses that join it
/// ([`SyncSlots`] uses it). Finished once with [`Self::finish`]; dropped
/// without finishing (the sync was stopped), each [`Join`] gets no result.
#[derive(Debug)]
pub struct Joinable<T> {
    tx: Arc<watch::Sender<Option<T>>>,
}

/// A wait for a [`Joinable`]'s result. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Join<T> {
    rx: watch::Receiver<Option<T>>,
}

impl<T: Clone> Default for Joinable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Joinable<T> {
    /// A result that is not there yet.
    pub fn new() -> Self {
        Self {
            tx: Arc::new(watch::Sender::new(None)),
        }
    }

    /// Another handle on the same result (the slot map keeps one).
    fn share(&self) -> Self {
        Self {
            tx: self.tx.clone(),
        }
    }

    /// How many waits for the result exist.
    pub fn waiting(&self) -> usize {
        self.tx.receiver_count()
    }

    /// A wait for the result.
    pub fn join(&self) -> Join<T> {
        Join {
            rx: self.tx.subscribe(),
        }
    }

    /// Gives the result to every [`Join`] (also to clones made later).
    pub fn finish(self, result: T) {
        self.tx.send_replace(Some(result));
    }
}

impl<T: Clone> Join<T> {
    /// The result once it is there; `None` when the sync ended without one
    /// (it was stopped).
    pub async fn wait(mut self) -> Option<T> {
        match self.rx.wait_for(Option::is_some).await {
            Ok(result) => result.clone(),
            Err(_) => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The loop
// ---------------------------------------------------------------------------

/// Tells the background sync loop about syncs the person pressed that
/// worked ([`Schedule::manual_synced`]). Cheap to clone; does nothing once the
/// loop has stopped.
#[derive(Debug, Clone)]
pub struct ManualSyncs<K> {
    tx: mpsc::UnboundedSender<Told<K>>,
    /// A refresh is queued and not yet taken by the loop: more asks join it.
    refresh_queued: Arc<AtomicBool>,
}

/// What [`ManualSyncs`] tells the loop.
#[derive(Debug)]
enum Told<K> {
    Synced(K),
    Refresh,
}

impl<K> ManualSyncs<K> {
    /// A pressed sync of `key` worked.
    pub fn synced(&self, key: K) {
        let _ = self.tx.send(Told::Synced(key));
    }

    /// Asks the loop to read the candidates again now rather than at the
    /// next refresh: a person signed out, so their watchers end at once.
    /// Asks while one is queued join it (one read of the candidates).
    pub fn refresh(&self) {
        if !self.refresh_queued.swap(true, Ordering::SeqCst) && self.tx.send(Told::Refresh).is_err()
        {
            self.refresh_queued.store(false, Ordering::SeqCst);
        }
    }

    /// Whether the loop it reports to has stopped.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// The running background sync loop. [`Self::stop`] ends it and every sync it
/// started; dropping it without stopping aborts them.
#[derive(Debug)]
pub struct BackgroundSync<K> {
    stop: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    manual: ManualSyncs<K>,
    status: StatusBoard<K>,
}

impl<K: Clone + Eq + Hash + Send + Sync + 'static> BackgroundSync<K> {
    /// Starts the loop for `host` on `runtime`, with a random seed for the
    /// jitter.
    ///
    /// # Panics
    ///
    /// If `config` is invalid ([`BackgroundSyncConfig::validate`]); the hosts
    /// validate their settings before.
    pub fn spawn<H: BackgroundHost<Key = K>>(
        host: Arc<H>,
        config: BackgroundSyncConfig,
        runtime: &tokio::runtime::Handle,
    ) -> Self {
        use std::hash::BuildHasher as _;
        let seed = std::collections::hash_map::RandomState::new().hash_one(0u8);
        Self::spawn_seeded(host, config, seed, runtime)
    }

    /// [`Self::spawn`] with a given seed (tests).
    ///
    /// # Panics
    ///
    /// As [`Self::spawn`].
    pub fn spawn_seeded<H: BackgroundHost<Key = K>>(
        host: Arc<H>,
        config: BackgroundSyncConfig,
        seed: u64,
        runtime: &tokio::runtime::Handle,
    ) -> Self {
        if let Err(what) = config.validate() {
            panic!("invalid background sync setting: {what}");
        }
        let (stop, stopped) = oneshot::channel();
        let (tx, manual) = mpsc::unbounded_channel();
        let refresh_queued = Arc::new(AtomicBool::new(false));
        let status = StatusBoard::new();
        let task = runtime.spawn(run(
            host,
            config,
            seed,
            stopped,
            (manual, refresh_queued.clone()),
            status.clone(),
        ));
        Self {
            stop: Some(stop),
            task: Some(task),
            manual: ManualSyncs { tx, refresh_queued },
            status,
        }
    }

    /// Where the host reports syncs the person pressed.
    pub fn manual_syncs(&self) -> ManualSyncs<K> {
        self.manual.clone()
    }

    /// What the loop publishes for the host's windows: which accounts sync
    /// now and when each is due next.
    pub fn status(&self) -> StatusBoard<K> {
        self.status.clone()
    }

    /// Stops the loop and waits until it and every sync it started have ended.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }

    /// Whether the loop has ended.
    pub fn is_finished(&self) -> bool {
        self.task
            .as_ref()
            .is_none_or(tokio::task::JoinHandle::is_finished)
    }
}

impl<K> Drop for BackgroundSync<K> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The change reports of one watcher, coalesced: however many changes the
/// server reports, at most one report of the watcher waits for the loop.
#[derive(Default)]
struct Report {
    /// A report is queued and not yet taken by the loop.
    queued: AtomicBool,
    /// The latest "WeMailIt changed it itself at" of the reports since.
    own: Mutex<Option<Instant>>,
}

impl Report {
    /// Notes a change; whether the caller should queue a report.
    fn note(&self, own: Option<Instant>) -> bool {
        {
            let mut kept = self
                .own
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *kept = (*kept).max(own);
        }
        !self.queued.swap(true, Ordering::SeqCst)
    }

    /// Takes the report (the loop): the next change queues a new one.
    fn take(&self) -> Option<Instant> {
        self.queued.store(false, Ordering::SeqCst);
        self.own
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// The watchers the loop runs ([`crate::watch`]).
struct Watchers<K> {
    plan: Watches<K>,
    tasks: JoinSet<Watched>,
    keys: HashMap<tokio::task::Id, K>,
    stoppers: HashMap<K, WatchStopper>,
    /// The reports of the running watchers.
    reports: HashMap<K, Arc<Report>>,
    /// Holds at most one report per watcher (room for `max` and more), so
    /// one account's flood can never push another's report out.
    changes: mpsc::Sender<K>,
    max: usize,
}

impl<K: Clone + Eq + Hash + Send + Sync + 'static> Watchers<K> {
    /// The loop took the report of `key`: when WeMailIt itself last changed
    /// its mail, as the reports since said.
    fn take_report(&mut self, key: &K) -> Option<Instant> {
        let own = self.reports.get(key).and_then(|r| r.take());
        if !self.stoppers.contains_key(key) {
            // Its watcher has ended: nothing more comes from it.
            self.reports.remove(key);
        }
        own
    }

    /// Starts and stops watchers for what `schedule` holds now.
    fn update<H: BackgroundHost<Key = K>>(&mut self, host: &Arc<H>, schedule: &Schedule<K>) {
        if self.max == 0 {
            return;
        }
        let plan = self.plan.plan(
            Instant::now(),
            &schedule.watchable(),
            |k| schedule.holds(k),
            self.max,
        );
        for key in plan.stop {
            if let Some(stopper) = self.stoppers.get(&key) {
                stopper.stop();
            }
        }
        for (key, _) in plan.start {
            let changes = self.changes.clone();
            let reported = key.clone();
            let report = Arc::new(Report::default());
            let noted = report.clone();
            let (control, stopper) = WatchControl::new(move |own| {
                if noted.note(own) && changes.try_send(reported.clone()).is_err() {
                    // The loop has stopped (the queue has room for every
                    // watcher): the next change tries again.
                    noted.queued.store(false, Ordering::SeqCst);
                }
            });
            self.reports.insert(key.clone(), report);
            let task_host = host.clone();
            let task_key = key.clone();
            let handle = self
                .tasks
                .spawn(async move { task_host.watch(task_key, control).await });
            self.keys.insert(handle.id(), key.clone());
            self.stoppers.insert(key, stopper);
        }
    }

    /// Books a watcher that ended; parks its account after a refused
    /// password.
    fn ended(
        &mut self,
        done: Result<(tokio::task::Id, Watched), tokio::task::JoinError>,
        schedule: &mut Schedule<K>,
    ) {
        let (id, outcome) = match done {
            Ok(done) => done,
            // A panicking host watch counts as a failure.
            Err(err) => (err.id(), Watched::Failed),
        };
        let Some(key) = self.keys.remove(&id) else {
            return;
        };
        self.stoppers.remove(&key);
        // A report it queued last is still taken (and counted) by the loop.
        if let Some(report) = self.reports.remove(&key) {
            if report.queued.load(Ordering::SeqCst) {
                self.reports.insert(key.clone(), report);
            }
        }
        tracing::debug!(outcome = outcome.as_str(), "mail watcher ended");
        let now = Instant::now();
        if let Some(credential) = self.plan.finished(&key, now, outcome) {
            schedule.refused_while_watching(&key, now, credential);
        }
    }

    /// Asks every watcher to end cleanly, waits at most
    /// [`crate::watch::WATCH_STOP_WAIT`] (twice: `DONE`, then `LOGOUT`) and
    /// ends the rest.
    async fn stop(mut self) {
        for stopper in self.stoppers.values() {
            stopper.stop();
        }
        let wait = crate::watch::WATCH_STOP_WAIT.saturating_mul(2);
        let _ = tokio::time::timeout(wait, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await;
        self.tasks.shutdown().await;
    }
}

async fn run<H: BackgroundHost>(
    host: Arc<H>,
    config: BackgroundSyncConfig,
    seed: u64,
    mut stopped: oneshot::Receiver<()>,
    (mut manual, refresh_queued): (mpsc::UnboundedReceiver<Told<H::Key>>, Arc<AtomicBool>),
    status: StatusBoard<H::Key>,
) {
    let refresh = config.refresh;
    // One report per watcher at most, for watchers running and ending.
    let (changes, mut reported) = mpsc::channel(config.max_watchers.saturating_mul(2).max(1));
    let mut watchers = Watchers {
        plan: Watches::new(
            WatchTiming {
                retry: config.watch_retry,
                max_backoff: config.max_backoff,
                jitter_percent: config.jitter_percent,
            },
            seed.rotate_left(17) ^ 0x5741_5443_4845_5253,
        ),
        tasks: JoinSet::new(),
        keys: HashMap::new(),
        stoppers: HashMap::new(),
        reports: HashMap::new(),
        changes,
        max: config.max_watchers,
    };
    let mut schedule = Schedule::new(config, seed);
    let mut tasks: JoinSet<Attempt> = JoinSet::new();
    let mut keys: HashMap<tokio::task::Id, H::Key> = HashMap::new();
    let mut next_refresh = Instant::now();
    tracing::debug!("background sync started");
    loop {
        if Instant::now() >= next_refresh {
            let list = tokio::select! {
                list = host.candidates() => list,
                _ = &mut stopped => break,
            };
            match list {
                Ok(list) => schedule.update(Instant::now(), list),
                Err(CandidatesUnavailable) => {
                    tracing::debug!("background sync: candidates not available; schedule kept");
                }
            }
            next_refresh = Instant::now() + refresh;
        }
        for key in schedule.take_due(Instant::now()) {
            let task_host = host.clone();
            let task_key = key.clone();
            let handle = tasks.spawn(async move { task_host.sync(task_key).await });
            keys.insert(handle.id(), key);
        }
        watchers.update(&host, &schedule);
        status.publish(schedule.snapshot());
        let mut wake = schedule
            .next_wake()
            .map_or(next_refresh, |at| at.min(next_refresh));
        if let Some(at) = watchers.plan.next_wake(Instant::now()) {
            wake = wake.min(at);
        }
        tokio::select! {
            _ = &mut stopped => break,
            Some(done) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let (id, attempt) = match done {
                    Ok((id, attempt)) => (id, attempt),
                    // A panicking host sync counts as a failure.
                    Err(err) => (err.id(), Attempt::Failed),
                };
                if let Some(key) = keys.remove(&id) {
                    tracing::debug!(outcome = attempt.as_str(), "background sync");
                    let now = Instant::now();
                    let credential = schedule.credential_of(&key);
                    schedule.finish(&key, now, attempt);
                    if let (Attempt::Synced, Some(credential)) = (attempt, credential) {
                        watchers.plan.synced(&key, now, credential);
                    }
                }
            }
            Some(done) = watchers.tasks.join_next_with_id(), if !watchers.tasks.is_empty() => {
                watchers.ended(done, &mut schedule);
            }
            Some(key) = reported.recv() => {
                tracing::debug!("mail watcher reported a change");
                let own = watchers.take_report(&key);
                schedule.changed(&key, Instant::now(), own);
            }
            Some(told) = manual.recv() => match told {
                Told::Synced(key) => {
                    let now = Instant::now();
                    schedule.manual_synced(&key, now);
                    if let Some(credential) = schedule.credential_of(&key) {
                        watchers.plan.synced(&key, now, credential);
                    }
                }
                Told::Refresh => {
                    refresh_queued.store(false, Ordering::SeqCst);
                    next_refresh = Instant::now();
                }
            },
            () = tokio::time::sleep_until(wake) => {}
        }
    }
    // Ends the syncs that still run (dropping one keeps what it synced), and
    // the watchers cleanly (`DONE`, `LOGOUT`).
    tasks.shutdown().await;
    watchers.stop().await;
    status.publish(HashMap::new());
    tracing::debug!("background sync stopped");
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
