//! The calendar operations of an owner's scope ([`crate::calendar`]).
//!
//! - Every operation keeps to the accounts the scope sees, each with the
//!   mail host it points at now ([`Visible`]); ids are looked up within
//!   them, so another owner's (or a hidden account's) calendar or event is
//!   "not found", exactly like a missing one.
//! - A calendar sync of an account (discovery, then a sync of each event
//!   calendar found, through the DAV base) asked for by the person runs in
//!   a task of its own and remembers that the person asked for calendars
//!   (so background sync may find them from then on); a second request
//!   joins the running one. Calendar and contacts syncs of one owner take
//!   the same turn (`Inner::contacts_turns`): one DAV sync of a person at a
//!   time, so the owner's connections are shared with mail.
//! - Background sync runs an account's calendar sync after its mail and
//!   contacts syncs, in the same slot, only once the person asked for
//!   calendars and when due (the contacts waits).

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::watch;

use super::{account_not_found, Scope};
use crate::calendar::event::{
    day_text, local_text, occurrences, occurrences_within, person_view, rule_summary, shown_zone,
    Details, Indexed, Kind,
};
use crate::calendar::rrule::{Budget, RANGE_WORK};
use crate::calendar::tz;
use crate::calendar::{
    AccountCalendars, Calendar, CalendarBackground, CalendarList, CalendarOutcome, CalendarSync,
    CalendarSyncState, EventDetails, EventQuery, EventRange, MeetingRole, Occurrence, RepliesBy,
    MAX_OCCURRENCES, MAX_OCCURRENCES_PER_EVENT, MAX_RANGE_BYTES, MAX_RANGE_EVENTS,
    MAX_RANGE_SECONDS, MAX_ZONE_CHARS,
};
use crate::contacts::{CONTACTS_BACKGROUND_INTERVAL, CONTACTS_BACKGROUND_RETRY};
use crate::dav::{
    host_key, DavCollection, DavDiscovery, DavKind, DavStorageLimit, DavSync, DavUnavailable,
};
use crate::error::{Error, Result};
use crate::model::{Account, AccountId, CalendarEventId, DavCollectionId};
use crate::store::Visible;

/// A calendar sync of one account, as [`super::Inner`] keeps it.
#[derive(Debug)]
pub(crate) struct CalendarRun {
    state: CalendarSyncState,
    /// The mail host the state is about.
    host: String,
    /// Becomes `true` when the sync ends.
    done: watch::Sender<bool>,
    /// The running sync is background sync's.
    background: bool,
    /// A request joined the running background sync.
    asked: bool,
    /// The state before the running background sync started.
    before: Option<CalendarSyncState>,
}

fn runs_poisoned() -> Error {
    Error::Internal("calendar sync lock poisoned".into())
}

fn event_not_found(id: CalendarEventId) -> Error {
    Error::NotFound {
        what: "event",
        id: id.0,
    }
}

fn calendar_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "calendar",
        id: id.0,
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Whether a collection is an event calendar (it says it holds events, or
/// says nothing): task-only calendars are left out.
pub(crate) fn is_event_calendar(c: &DavCollection) -> bool {
    c.kind == DavKind::Calendar
        && (c.components.is_empty()
            || c.components
                .iter()
                .any(|x| x.eq_ignore_ascii_case("VEVENT")))
}

/// Whether a background calendar sync is due after `state` at `now`.
fn background_due(state: &CalendarSyncState, now: i64) -> bool {
    match state {
        CalendarSyncState::Idle => true,
        CalendarSyncState::Running { .. } => false,
        CalendarSyncState::Finished { at, outcome, .. } => {
            let wait = match outcome {
                CalendarOutcome::Synced { .. } => CONTACTS_BACKGROUND_INTERVAL,
                _ => CONTACTS_BACKGROUND_RETRY,
            };
            let wait = i64::try_from(wait.as_secs()).unwrap_or(i64::MAX);
            now >= at.saturating_add(wait)
        }
    }
}

/// The viewer's zone of an events query, checked.
pub(crate) fn viewer_zone(name: &str) -> Result<jiff::tz::TimeZone> {
    if name.chars().count() > MAX_ZONE_CHARS || !tz::plausible_zone_name(name) {
        return Err(Error::invalid_config(
            "timeZone",
            "must be an IANA time zone",
        ));
    }
    jiff::tz::TimeZone::get(name)
        .map_err(|_| Error::invalid_config("timeZone", "must be an IANA time zone"))
}

/// A background calendar sync in progress (see the contacts one).
struct BackgroundRun {
    scope: Scope,
    id: AccountId,
    host: String,
    ended: bool,
}

impl BackgroundRun {
    fn end(mut self, outcome: CalendarOutcome, failed: Vec<DavCollectionId>) {
        self.ended = true;
        self.scope.set_calendar_state(
            self.id,
            &self.host,
            CalendarSyncState::Finished {
                at: unix_now(),
                outcome,
                failed,
            },
            true,
        );
    }
}

/// One events query's turn: one of the owner's
/// ([`crate::calendar::RANGES_PER_OWNER`]) and one of the engine's
/// ([`crate::calendar::RANGES_ENGINE_WIDE`]); released when dropped. The
/// reminders poll takes one too (`calendar_write`).
pub(super) struct RangeTurn {
    inner: std::sync::Arc<super::Inner>,
    owner: crate::owner::OwnerId,
    _owner_slot: tokio::sync::OwnedSemaphorePermit,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

impl RangeTurn {
    /// Waits up to [`crate::calendar::RANGE_WAIT`] for a turn, else busy.
    pub(super) async fn take(
        inner: &std::sync::Arc<super::Inner>,
        owner: &crate::owner::OwnerId,
    ) -> Result<Self> {
        let busy = || {
            Error::Busy("Many calendar views are being read at once; try again in a moment".into())
        };
        let owner_turns = {
            let mut turns = inner
                .range_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            turns
                .entry(owner.clone())
                .or_insert_with(|| {
                    std::sync::Arc::new(tokio::sync::Semaphore::new(
                        crate::calendar::RANGES_PER_OWNER,
                    ))
                })
                .clone()
        };
        let slots = inner.range_slots.clone();
        let both = async move {
            let owner_slot = owner_turns.acquire_owned().await.ok()?;
            let slot = slots.acquire_owned().await.ok()?;
            Some((owner_slot, slot))
        };
        let taken = tokio::time::timeout(crate::calendar::RANGE_WAIT, both).await;
        let Ok(Some((owner_slot, slot))) = taken else {
            Self::tidy(inner, owner);
            return Err(busy());
        };
        Ok(Self {
            inner: inner.clone(),
            owner: owner.clone(),
            _owner_slot: owner_slot,
            _slot: slot,
        })
    }

    /// Forgets the owner's turns when nobody holds or waits for one.
    fn tidy(inner: &super::Inner, owner: &crate::owner::OwnerId) {
        let mut turns = inner
            .range_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if turns.get(owner).is_some_and(|s| {
            std::sync::Arc::strong_count(s) == 1
                && s.available_permits() == crate::calendar::RANGES_PER_OWNER
        }) {
            turns.remove(owner);
        }
    }
}

impl Drop for RangeTurn {
    fn drop(&mut self) {
        // This turn's permit (which holds the semaphore too) goes back when
        // the fields drop, right after: the owner's entry is forgotten when
        // nobody else holds or waits for a turn.
        let mut turns = self
            .inner
            .range_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if turns.get(&self.owner).is_some_and(|s| {
            std::sync::Arc::strong_count(s) == 2
                && s.available_permits() + 1 == crate::calendar::RANGES_PER_OWNER
        }) {
            turns.remove(&self.owner);
        }
    }
}

impl Drop for BackgroundRun {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let Ok(mut runs) = self.scope.inner().calendar_runs.lock() else {
            return;
        };
        let key = (self.scope.owner.clone(), self.id);
        let Some(run) = runs.get_mut(&key).filter(|r| r.host == self.host) else {
            return;
        };
        let carry_on = run.asked && tokio::runtime::Handle::try_current().is_ok();
        if carry_on {
            run.background = false;
            run.asked = false;
            run.before = None;
            drop(runs);
            let scope = self.scope.clone();
            let (id, host) = (self.id, self.host.clone());
            tokio::spawn(async move { scope.calendar_task(id, host).await });
        } else {
            run.state = run.before.take().unwrap_or(CalendarSyncState::Idle);
            run.background = false;
            run.asked = false;
            run.done.send_replace(true);
        }
    }
}

impl Scope {
    /// The accounts this scope sees, with their current mail hosts.
    pub(super) async fn calendar_visible(&self) -> Result<Vec<Visible>> {
        Ok(self
            .accounts()
            .await?
            .into_iter()
            .map(|a| Visible {
                account: a.id,
                host: host_key(&a.config.imap.host),
            })
            .collect())
    }

    /// The calendar sync of `account` (on its current host) and its totals.
    async fn calendar_sync_of(&self, account: &Account) -> Result<CalendarSync> {
        let host = host_key(&account.config.imap.host);
        let (state, background) = {
            let runs = self
                .inner()
                .calendar_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            runs.get(&(self.owner.clone(), account.id))
                .filter(|r| r.host == host)
                .map_or((CalendarSyncState::Idle, false), |r| {
                    let running = matches!(r.state, CalendarSyncState::Running { .. });
                    (r.state.clone(), running && r.background)
                })
        };
        let owner = self.owner.clone();
        let id = account.id;
        let (events, last_synced_at) = self
            .db()
            .read(move |s| s.account_calendar_totals(&owner, id, &host))
            .await?;
        Ok(CalendarSync {
            state,
            events,
            last_synced_at,
            background,
        })
    }

    /// Forgets the calendar sync state of account `id` (it was removed).
    pub(super) fn forget_calendar_run(&self, id: AccountId) {
        if let Ok(mut runs) = self.inner().calendar_runs.lock() {
            runs.remove(&(self.owner.clone(), id));
        }
    }

    /// Forgets the calendar sync state of account `id`, as a restart does
    /// (tests).
    #[cfg(test)]
    pub(crate) fn forget_calendar_run_for_tests(&self, id: AccountId) {
        self.forget_calendar_run(id);
    }

    /// Whether a calendar sync state of account `id` is kept (tests).
    #[cfg(test)]
    pub(crate) fn has_calendar_run(&self, id: AccountId) -> bool {
        self.inner()
            .calendar_runs
            .lock()
            .is_ok_and(|runs| runs.contains_key(&(self.owner.clone(), id)))
    }

    /// [`OwnerHandle::calendars`](crate::OwnerHandle::calendars).
    pub(crate) async fn calendars(&self) -> Result<CalendarList> {
        let owner = self.owner.clone();
        let found = self.db().read(move |s| s.calendars_asked(&owner)).await?;
        let mut accounts = Vec::new();
        for account in self.accounts().await? {
            let owner = self.owner.clone();
            let id = account.id;
            let host = host_key(&account.config.imap.host);
            let calendars = self
                .db()
                .read(move |s| s.calendars(&owner, id, &host))
                .await?;
            let sync = self.calendar_sync_of(&account).await?;
            accounts.push(AccountCalendars {
                account: id,
                calendars,
                sync,
            });
        }
        Ok(CalendarList { found, accounts })
    }

    /// [`OwnerHandle::calendar_sync`](crate::OwnerHandle::calendar_sync).
    pub(crate) async fn calendar_sync(&self, id: AccountId) -> Result<CalendarSync> {
        let account = self.account(id).await?;
        self.calendar_sync_of(&account).await
    }

    /// [`OwnerHandle::sync_calendars`](crate::OwnerHandle::sync_calendars).
    pub(crate) async fn sync_calendars(
        &self,
        id: AccountId,
        wait: Duration,
    ) -> Result<CalendarSync> {
        let account = self.account(id).await?;
        // Asked for: background sync may look for calendars from now on.
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.set_calendars_asked(&owner))
            .await?;
        let host = host_key(&account.config.imap.host);
        let key = (self.owner.clone(), id);
        let mut done = {
            let mut runs = self
                .inner()
                .calendar_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            let running = runs
                .get_mut(&key)
                .filter(|r| r.host == host && matches!(r.state, CalendarSyncState::Running { .. }));
            if let Some(run) = running {
                if run.background {
                    run.asked = true;
                }
                run.done.subscribe()
            } else {
                let (tx, rx) = watch::channel(false);
                runs.insert(
                    key.clone(),
                    CalendarRun {
                        state: CalendarSyncState::Running {
                            started_at: unix_now(),
                            finding: true,
                            calendars_done: 0,
                            calendars_total: 0,
                        },
                        host: host.clone(),
                        done: tx,
                        background: false,
                        asked: false,
                        before: None,
                    },
                );
                let scope = self.clone();
                tokio::spawn(async move { scope.calendar_task(id, host).await });
                rx
            }
        };
        let _ = tokio::time::timeout(wait, done.wait_for(|d| *d)).await;
        self.calendar_sync_of(&account).await
    }

    /// A calendar sync asked for, in a task of its own.
    async fn calendar_task(self, id: AccountId, host: String) {
        let turn = self.contacts_turn();
        let _turn = turn.lock().await;
        let (outcome, failed) = self.run_calendar_sync(id).await;
        self.set_calendar_state(
            id,
            &host,
            CalendarSyncState::Finished {
                at: unix_now(),
                outcome,
                failed,
            },
            true,
        );
    }

    /// [`OwnerHandle::sync_calendars_in_background`](crate::OwnerHandle::sync_calendars_in_background).
    pub(crate) async fn sync_calendars_in_background(
        &self,
        id: AccountId,
    ) -> Result<CalendarBackground> {
        let account = self.account(id).await?;
        let owner = self.owner.clone();
        if !self.db().read(move |s| s.calendars_asked(&owner)).await? {
            return Ok(CalendarBackground::NotAsked);
        }
        let host = host_key(&account.config.imap.host);
        let key = (self.owner.clone(), id);
        let turn = self.contacts_turn();
        let Ok(_turn) = turn.try_lock() else {
            return Ok(CalendarBackground::Busy);
        };
        {
            let mut runs = self
                .inner()
                .calendar_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            let before = runs.get(&key).filter(|r| r.host == host).map(|r| &r.state);
            if let Some(state) = before {
                if matches!(state, CalendarSyncState::Running { .. }) {
                    return Ok(CalendarBackground::Busy);
                }
                if !background_due(state, unix_now()) {
                    return Ok(CalendarBackground::NotDue);
                }
            }
            let before = before.cloned();
            let (tx, _) = watch::channel(false);
            runs.insert(
                key,
                CalendarRun {
                    state: CalendarSyncState::Running {
                        started_at: unix_now(),
                        finding: true,
                        calendars_done: 0,
                        calendars_total: 0,
                    },
                    host: host.clone(),
                    done: tx,
                    background: true,
                    asked: false,
                    before,
                },
            );
        }
        let run = BackgroundRun {
            scope: self.clone(),
            id,
            host,
            ended: false,
        };
        let (outcome, failed) = self.run_calendar_sync(id).await;
        run.end(outcome.clone(), failed);
        Ok(CalendarBackground::Ran(outcome))
    }

    fn set_calendar_state(&self, id: AccountId, host: &str, state: CalendarSyncState, end: bool) {
        let Ok(mut runs) = self.inner().calendar_runs.lock() else {
            return;
        };
        if let Some(run) = runs.get_mut(&(self.owner.clone(), id)) {
            if run.host == host {
                run.state = state;
                if end {
                    run.background = false;
                    run.asked = false;
                    run.before = None;
                    run.done.send_replace(true);
                }
            }
        }
    }

    /// Whether calendar `id` is shown now (a hidden one is never
    /// downloaded; it may have been hidden while the sync ran).
    async fn calendar_shown_now(&self, id: DavCollectionId) -> bool {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.dav_collection(&owner, id))
            .await
            .ok()
            .flatten()
            .is_some_and(|c| c.public.shown)
    }

    /// Finds the account's calendars and syncs each shown event calendar.
    /// One calendar that fails (its own storage limit, refused or broken
    /// answers, an error) does not stop the others: the outcome is then the
    /// worst of the failures, with the calendars that failed. A sign-in
    /// refusal, an account or owner limit, or a host that cannot be reached
    /// stops the sync (the others would fail the same way).
    #[allow(clippy::too_many_lines)] // one sync step after another, kept together
    async fn run_calendar_sync(&self, id: AccountId) -> (CalendarOutcome, Vec<DavCollectionId>) {
        let failed = |scope: &Scope, err: &Error| {
            tracing::info!(
                owner = %scope.owner,
                account = %id,
                error = %err,
                "calendar sync failed"
            );
            CalendarOutcome::Failed {
                error: scope.client_error(err),
            }
        };
        // Upkeep: this owner's calendars gone from the server more than 30
        // days ago are forgotten now, even when discovery then fails.
        let owner = self.owner.clone();
        let now = unix_now();
        match self
            .db()
            .call(move |s| s.forget_gone_collections(&owner, DavKind::Calendar, now))
            .await
        {
            Ok(0) => {}
            Ok(n) => tracing::info!(owner = %self.owner, calendars = n, "forgot gone calendars"),
            Err(e) => {
                tracing::info!(owner = %self.owner, error = %e, "gone calendars upkeep failed");
            }
        }
        let host = match self.account(id).await {
            Ok(a) => host_key(&a.config.imap.host),
            Err(e) => return (failed(self, &e), Vec::new()),
        };
        let collections = match self.discover_dav(id, DavKind::Calendar).await {
            Ok(DavDiscovery::Found { collections, .. }) => collections,
            Ok(DavDiscovery::NoneFound { tried }) => {
                return (CalendarOutcome::NoneFound { tried }, Vec::new())
            }
            Ok(DavDiscovery::SignInRefused) => return (CalendarOutcome::SignInRefused, Vec::new()),
            Ok(DavDiscovery::Unavailable { reason }) => {
                return (CalendarOutcome::Unavailable { reason }, Vec::new())
            }
            Err(e) => return (failed(self, &e), Vec::new()),
        };
        // Hidden ones are listed but not downloaded (S6): showing one
        // starts a sync.
        let calendars: Vec<_> = collections.into_iter().filter(is_event_calendar).collect();
        let total = u32::try_from(calendars.len()).unwrap_or(u32::MAX);
        let started_at = unix_now();
        let mut complete = true;
        let mut failures: Vec<DavCollectionId> = Vec::new();
        // The worst problem so far: (how bad, the outcome).
        let mut worst: Option<(u8, CalendarOutcome)> = None;
        let mut note = |failures: &mut Vec<DavCollectionId>, cal, bad: u8, outcome| {
            failures.push(cal);
            if worst.as_ref().is_none_or(|(b, _)| bad > *b) {
                worst = Some((bad, outcome));
            }
        };
        for (done, cal) in calendars.iter().enumerate() {
            self.set_calendar_state(
                id,
                &host,
                CalendarSyncState::Running {
                    started_at,
                    finding: false,
                    calendars_done: u32::try_from(done).unwrap_or(u32::MAX),
                    calendars_total: total,
                },
                false,
            );
            if !cal.shown || !self.calendar_shown_now(cal.id).await {
                continue;
            }
            match self.sync_dav_collection(cal.id).await {
                Ok(DavSync::Synced(report)) => complete &= report.complete,
                Ok(DavSync::TooLargeToKeep {
                    limit: limit @ DavStorageLimit::Collection,
                    ..
                }) => note(
                    &mut failures,
                    cal.id,
                    1,
                    CalendarOutcome::TooLargeToKeep { limit },
                ),
                Ok(DavSync::TooLargeToKeep { limit, .. }) => {
                    failures.push(cal.id);
                    return (CalendarOutcome::TooLargeToKeep { limit }, failures);
                }
                Ok(DavSync::SignInRefused) => {
                    return (CalendarOutcome::SignInRefused, Vec::new());
                }
                Ok(DavSync::Unavailable {
                    reason:
                        reason @ (DavUnavailable::Unreachable
                        | DavUnavailable::NotHttps
                        | DavUnavailable::Tls),
                }) => {
                    failures.push(cal.id);
                    return (CalendarOutcome::Unavailable { reason }, failures);
                }
                Ok(DavSync::Unavailable { reason }) => note(
                    &mut failures,
                    cal.id,
                    2,
                    CalendarOutcome::Unavailable { reason },
                ),
                // Gone from the server meanwhile.
                Err(Error::NotFound { .. }) => {}
                Err(e) => {
                    let outcome = failed(self, &e);
                    note(&mut failures, cal.id, 3, outcome);
                }
            }
        }
        match worst {
            Some((_, outcome)) => (outcome, failures),
            None => (
                CalendarOutcome::Synced {
                    calendars: total,
                    complete,
                },
                failures,
            ),
        }
    }

    /// [`OwnerHandle::set_calendar_shown`](crate::OwnerHandle::set_calendar_shown).
    pub(crate) async fn set_calendar_shown(
        &self,
        id: DavCollectionId,
        shown: bool,
    ) -> Result<Calendar> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        let v = visible.clone();
        let account = self
            .db()
            .read(move |s| s.visible_calendar(&owner, &v, id))
            .await?
            .ok_or_else(|| calendar_not_found(id))?;
        // Hiding drops what was stored (it is never downloaded while
        // hidden); showing marks it for the next sync to fetch whole.
        let owner = self.owner.clone();
        let v = visible.clone();
        self.db()
            .call(move |s| s.set_calendar_shown(&owner, &v, id, shown))
            .await?
            .ok_or_else(|| calendar_not_found(id))?;
        let host = visible
            .iter()
            .find(|v| v.account == account)
            .map(|v| v.host.clone())
            .ok_or_else(|| calendar_not_found(id))?;
        let owner = self.owner.clone();
        let list = self
            .db()
            .read(move |s| s.calendars(&owner, account, &host))
            .await?;
        list.into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| calendar_not_found(id))
    }

    /// [`OwnerHandle::calendar_events`](crate::OwnerHandle::calendar_events).
    pub(crate) async fn calendar_events(&self, query: EventQuery) -> Result<EventRange> {
        if query.to <= query.from {
            return Err(Error::invalid_config("to", "must be after from"));
        }
        if query.to.saturating_sub(query.from) > MAX_RANGE_SECONDS {
            return Err(Error::invalid_config("to", "the range is too long"));
        }
        let viewer = viewer_zone(&query.time_zone)?;
        let own = self.own_addresses().await?;
        let visible = self.calendar_visible().await?;
        // A turn of the owner's few and the engine's few (S2): the rows and
        // their expansion are held only while it lasts.
        let _turn = RangeTurn::take(&self.engine.inner, &self.owner).await?;
        let owner = self.owner.clone();
        let (from, to, show_declined) = (query.from, query.to, query.show_declined);
        let rows = self
            .db()
            .read(move |s| {
                s.calendar_range(
                    &owner,
                    &visible,
                    from,
                    to,
                    MAX_RANGE_EVENTS,
                    MAX_RANGE_BYTES,
                )
            })
            .await?;
        // Expanding is bounded work on the index rows, off the runtime.
        tokio::task::spawn_blocking(move || expand(&rows, from, to, &viewer, &own, show_declined))
            .await
            .map_err(|_| Error::Internal("reading events stopped".into()))
    }

    /// The address of each account the scope sees (lower case): the
    /// account's own events and answers.
    pub(crate) async fn own_addresses(&self) -> Result<HashMap<AccountId, String>> {
        Ok(self
            .accounts()
            .await?
            .into_iter()
            .map(|a| (a.id, a.config.email.trim().to_lowercase()))
            .collect())
    }

    /// [`OwnerHandle::calendar_event`](crate::OwnerHandle::calendar_event).
    pub(crate) async fn calendar_event(&self, id: CalendarEventId) -> Result<EventDetails> {
        let accounts = self.accounts().await?;
        let visible: Vec<Visible> = accounts
            .iter()
            .map(|a| Visible {
                account: a.id,
                host: host_key(&a.config.imap.host),
            })
            .collect();
        let owner = self.owner.clone();
        let row = self
            .db()
            .read(move |s| s.calendar_event(&owner, &visible, id))
            .await?
            .ok_or_else(|| event_not_found(id))?;
        let own = accounts
            .iter()
            .find(|a| a.id == row.account)
            .map(|a| a.config.email.clone())
            .ok_or_else(|| account_not_found(row.account))?;
        let indexed: Indexed = serde_json::from_str(&row.data)
            .map_err(|_| Error::Internal("an indexed event cannot be read".into()))?;
        let details: Details = serde_json::from_str(&row.details)
            .map_err(|_| Error::Internal("an indexed event cannot be read".into()))?;
        // The component's own times, in UTC for floating ones.
        let (occ, _) = occurrences(
            &Indexed {
                rule: None,
                rdates: Vec::new(),
                exdates: Vec::new(),
                exdate_days: Vec::new(),
                overridden: Vec::new(),
                ..indexed.clone()
            },
            i64::MIN / 4,
            i64::MAX / 4,
            &jiff::tz::TimeZone::UTC,
            1,
        );
        let first = occ.first();
        let mine = [own.to_lowercase()];
        let role = indexed.role(&mine);
        Ok(EventDetails {
            role,
            my_answer: indexed.my_answer(&mine),
            declined: indexed.declined_by(&mine),
            replies_by: (role == MeetingRole::Attendee).then_some(if indexed.client_replies {
                RepliesBy::Wemailit
            } else {
                RepliesBy::Server
            }),
            revision: row.etag.clone(),
            id: row.id,
            calendar: row.calendar,
            account: row.account,
            calendar_name: row.calendar_name,
            read_only: row.read_only,
            summary: indexed.summary.clone(),
            location: indexed.location.clone(),
            description: details.description,
            status: indexed.status,
            free: indexed.free,
            start: first.map_or(indexed.start, |o| o.start),
            end: first.map_or(indexed.start, |o| o.end),
            all_day: first.is_some_and(|o| o.days.is_some()),
            start_date: first.and_then(|o| o.days).map(|d| day_text(d.0)),
            end_date: first.and_then(|o| o.days).map(|d| day_text(d.1)),
            time_zone: shown_zone(&indexed),
            start_local: (indexed.kind == Kind::Floating).then(|| local_text(indexed.start)),
            organizer: details.organizer.as_ref().map(|p| person_view(p, &own)),
            attendees: details
                .attendees
                .iter()
                .map(|p| person_view(p, &own))
                .collect(),
            attendees_more: details.attendees_more,
            rule: details
                .rule
                .as_ref()
                .map(|r| rule_summary(r, details.rule_parts.as_ref())),
            rule_unsupported: details.rule_unsupported,
            exceptions: details.exceptions,
            changed: indexed.recurrence_key.is_some(),
            original_start: details.original_start,
            original_start_local: details.original_start_local,
        })
    }
}

/// The occurrences of `rows` in `[from, to)`, in order, within the caps and
/// one work budget for the whole query.
fn expand(
    rows: &crate::store::RangeRows,
    from: i64,
    to: i64,
    viewer: &jiff::tz::TimeZone,
    own: &HashMap<AccountId, String>,
    show_declined: bool,
) -> EventRange {
    let budget = Budget::new(RANGE_WORK);
    let mut truncated = rows.truncated;
    let mut out: Vec<Occurrence> = Vec::new();
    for row in rows.rows.iter().take(MAX_RANGE_EVENTS) {
        let Ok(ev) = serde_json::from_str::<Indexed>(&row.data) else {
            continue;
        };
        // Meetings the account declined are shown only when asked for.
        let mine: Vec<String> = own.get(&row.account).cloned().into_iter().collect();
        let declined = ev.declined_by(&mine);
        if declined && !show_declined {
            continue;
        }
        let my_answer = ev.my_answer(&mine);
        let (occs, capped) =
            occurrences_within(&ev, from, to, viewer, MAX_OCCURRENCES_PER_EVENT, &budget);
        truncated |= capped || budget.spent();
        let zone = shown_zone(&ev);
        for o in occs {
            if out.len() >= MAX_OCCURRENCES {
                truncated = true;
                break;
            }
            out.push(Occurrence {
                key: format!("{}@{}", row.id.0, o.key),
                event: row.id,
                calendar: row.calendar,
                account: row.account,
                summary: ev.summary.clone(),
                location: ev.location.clone(),
                start: o.start,
                end: o.end,
                all_day: o.days.is_some(),
                start_date: o.days.map(|d| day_text(d.0)),
                end_date: o.days.map(|d| day_text(d.1)),
                time_zone: zone.clone(),
                status: ev.status,
                free: ev.free,
                repeats: ev.repeats,
                changed: ev.recurrence_key.is_some(),
                rule_unsupported: ev.rule_unsupported,
                read_only: row.read_only,
                my_answer,
                declined,
            });
        }
        if out.len() >= MAX_OCCURRENCES {
            truncated = true;
            break;
        }
    }
    out.sort_by(|a, b| {
        b.all_day
            .cmp(&a.all_day)
            .then(a.start.cmp(&b.start))
            .then(a.key.cmp(&b.key))
    });
    EventRange {
        occurrences: out,
        truncated,
    }
}

#[cfg(test)]
mod range_turn_tests {
    use super::RangeTurn;
    use crate::calendar::{RANGES_ENGINE_WIDE, RANGES_PER_OWNER};
    use crate::engine::Engine;
    use crate::owner::OwnerId;
    use crate::tls::TlsSource;

    #[tokio::test(start_paused = true)]
    async fn a_person_has_a_few_range_turns_and_the_engine_a_few_more() {
        let scope = Engine::with_connector(crate::imap::session::Connector::for_tests(
            TlsSource::Platform,
            true,
        ));
        let inner = &scope.engine.inner;
        let ada = OwnerId::local();
        let mut held = Vec::new();
        for _ in 0..RANGES_PER_OWNER {
            held.push(RangeTurn::take(inner, &ada).await.unwrap());
        }
        // A third of the same person waits, then is busy (429).
        assert!(matches!(
            RangeTurn::take(inner, &ada).await,
            Err(crate::error::Error::Busy(_))
        ));
        // One ends: the next gets its turn.
        held.pop();
        held.push(RangeTurn::take(inner, &ada).await.unwrap());
        drop(held);
        assert!(
            inner.range_turns.lock().unwrap().is_empty(),
            "an owner without turns is forgotten"
        );
        // Engine-wide: other people fill the rest, then everyone waits.
        let mut others = Vec::new();
        for i in 0..RANGES_ENGINE_WIDE {
            let who = OwnerId::new(format!("person-{i}")).unwrap();
            others.push(RangeTurn::take(inner, &who).await.unwrap());
        }
        assert!(matches!(
            RangeTurn::take(inner, &ada).await,
            Err(crate::error::Error::Busy(_))
        ));
        drop(others);
        assert!(RangeTurn::take(inner, &ada).await.is_ok());
    }
}
