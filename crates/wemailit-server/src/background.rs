//! Background sync on the server: the accounts of people who use WeMailIt
//! now sync by themselves, through the engine's shared scheduler
//! ([`wemailit_core::background`]).
//!
//! - **Who**: people with a live session that can open mail (a WeMailIt
//!   password or a Mailbox Login sign-in, never a recovery or single sign-on
//!   session) that was seen within [`ACTIVE_WINDOW_SECONDS`] (30 minutes; the
//!   session store refreshes `last_seen_at` at most once a minute), or that has
//!   a mail window open and visible now ([`OpenWindows`]: it asked the sync
//!   status within [`OPEN_WINDOW_SECONDS`]). The status poll never refreshes
//!   the session, so one left alone still idles out (12 hours), which ends its
//!   background sync too. Other people's accounts are left alone, so a server
//!   with many idle people holds no connections for them.
//! - **Which accounts**: those the person's active sessions can open (all of
//!   them for a WeMailIt password session, only those at the checking IMAP
//!   server for a Mailbox Login session), and only with a stored mailbox
//!   password. The stored password's version is the credential token.
//! - **How**: with a [`MailAccess`] built for the person as the mail guard
//!   builds it, in the person's sync slot
//!   ([`AppState::sync_slots`](crate::AppState)): a Sync of the same account
//!   the person presses meanwhile joins it; a Sync of another account or of a
//!   folder makes it give way ([`wemailit_core::background::SyncSlots`]). It
//!   runs the engine's background variant
//!   ([`wemailit_core::OwnerHandle::sync_account_in_background`]: the
//!   connection limits and time limit of Sync, and it gives way to mail
//!   actions and Sent copies of the account). Background syncs do not count
//!   against the person's Sync rate limit.
//! - **A refused password** is never handled unattended: nothing is deleted
//!   and no session ends (a mail server refusing every login for a while
//!   would otherwise wipe everyone's stored passwords). The account is parked
//!   until a new password is stored or a Sync the person presses works, and
//!   the audit log records `mail.background_password_refused` (actor
//!   `background-sync`, the person as target, repeats of the same account
//!   merged). A Sync the person presses handles the refusal as always
//!   ([`MailAccess::password_rejected`]); one that joined a background sync
//!   handles it for the password version the background sync started with
//!   (a newer password stored meanwhile is kept, and the Sync then runs
//!   itself), and its audit entry says so (`"background": true`). Mailbox
//!   Login storing a new password ends the person's running background sync.
//! - **Authorization while it runs**: checked when a sync starts, and again
//!   every [`AUTH_RECHECK`] (15 seconds) while it runs: the person must still
//!   have an active session that reaches the account and the stored password
//!   must still be the one it started with. Otherwise the sync is ended (what
//!   it synced is kept). Signing out ends the person's running background
//!   sync at once ([`crate::AppState::stop_background_sync_of`]); a session
//!   revoked, a person disabled or a Mail Server trust withdrawn is seen by
//!   the next check, so a background sync runs at most 15 seconds (plus one
//!   database read) on an authorization that has ended.
//! - **How much**: one sync per person at a time, and at most a quarter of
//!   the engine's connections ([`EngineLimits::max_connections`]) for
//!   background syncs in all, so Sync, sending, opening mail and mail actions
//!   always have connections left.
//! - **Contacts**: after a background mail sync of an account that worked,
//!   its contacts sync runs in the person's slot taken again
//!   ([`MailAccess::begin_background_contacts`]), never beside the mail
//!   sync, under the same checks (it ends when the sync is no longer
//!   allowed) and giving way to any Sync pressed, also of the same account.
//!   The engine runs it only when due (15 minutes after one that synced,
//!   an hour after one that did not: no contacts service, sign-in refused,
//!   unavailable), so a mail host without CardDAV is asked at most hourly;
//!   a refused contacts sign-in never parks the account, ends a session or
//!   touches the stored password.
//! - **When**: every `WEMAILIT_BACKGROUND_SYNC_MINUTES` (default 5, `0` turns
//!   it off) per account, with the scheduler's jitter and backoff; a Sync the
//!   person pressed that worked pushes the account's next background sync one
//!   interval on.
//! - **The person's choice** (Settings → Mail, `store::mail_sync_choice`):
//!   every 5, 15 or 30 minutes, never more often than the server's interval
//!   ([`SyncChoice::interval`]); "Only When I Press Sync" leaves all their
//!   accounts out of background sync (read again at every refresh and before
//!   each sync, so a change counts within a minute and a sync never starts
//!   after it). A person whose choice cannot be read is skipped like one whose
//!   accounts cannot be read, and a sync of theirs waits as when busy.
//! - **What the mail window learns** (`GET /mail/sync-status`): the loop's
//!   [`StatusBoard`], kept in [`Running`].
//! - **A person who cannot be read** (their stored passwords or accounts,
//!   for example a database error): skipped at that refresh, logged with an
//!   error code, keeping what was listed for them before; only a failure to
//!   list the active people at all leaves the whole schedule as it was.
//!
//! [`EngineLimits::max_connections`]: wemailit_core::EngineLimits::max_connections

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use wemailit_core::background::{
    gave_way_error, Attempt, BackgroundHost, BackgroundSync, BackgroundSyncConfig, Candidate,
    CandidatesUnavailable, ManualSyncs, StatusBoard, SyncChoice,
};
use wemailit_core::calendar::CalendarBackground;
use wemailit_core::contacts::ContactsBackground;
use wemailit_core::watch::{WatchControl, Watched};
use wemailit_core::{AccountId, AuthDetail, ErrorCode as MailCode};

use crate::api::mail::{MailAccess, MailScope, SharedSyncResult};
use crate::store::{self, User};
use crate::AppState;

/// How recently a session must have been seen for its person's accounts to
/// sync in the background: 30 minutes.
pub const ACTIVE_WINDOW_SECONDS: i64 = 30 * 60;

/// How long after its last sync status request a session counts as having a
/// mail window open: 3 minutes. A visible window asks every few seconds, a
/// hidden or closed one not at all.
pub const OPEN_WINDOW_SECONDS: i64 = 3 * 60;

/// A person's first sync comes within this long after they sign in or open
/// the mail window: their Inbox is watched only after it.
const FIRST_SYNC_SPREAD: Duration = Duration::from_secs(10);

/// The sessions with a mail window open now, by session token hash, with when
/// each last asked the sync status. In memory only, and only ever an extra
/// reason to sync: whether a session is live, and what it may open, is always
/// read from the store.
#[derive(Debug, Default)]
pub(crate) struct OpenWindows(HashMap<[u8; 32], i64>);

impl OpenWindows {
    /// The session `hash` asked at `now`. Whether it had no window open
    /// before. Forgets the windows that are no longer open.
    pub fn note(&mut self, hash: [u8; 32], now: i64) -> bool {
        self.0.retain(|_, at| Self::is_open(*at, now));
        self.0.insert(hash, now).is_none()
    }

    /// The sessions with a window open at `now`.
    pub fn open(&self, now: i64) -> HashSet<[u8; 32]> {
        self.0
            .iter()
            .filter(|(_, at)| Self::is_open(**at, now))
            .map(|(hash, _)| *hash)
            .collect()
    }

    fn is_open(at: i64, now: i64) -> bool {
        now.saturating_sub(at) <= OPEN_WINDOW_SECONDS
    }
}

/// How often a running background sync checks that it is still allowed.
pub const AUTH_RECHECK: Duration = Duration::from_secs(15);

/// The longest an Inbox watcher whose person's access ended may take to end
/// cleanly (`DONE`, then `LOGOUT`, each bounded by
/// [`wemailit_core::watch::WATCH_STOP_WAIT`]) before it is dropped.
const WATCH_END_WAIT: Duration = Duration::from_secs(12);

/// The default of `WEMAILIT_BACKGROUND_SYNC_MINUTES`.
pub const DEFAULT_MINUTES: u32 = 5;

/// The largest `WEMAILIT_BACKGROUND_SYNC_MINUTES`: one day.
pub const MAX_MINUTES: u32 = 24 * 60;

/// Background sync settings of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundOptions {
    /// The scheduler's numbers.
    pub schedule: BackgroundSyncConfig,
    /// How recently a session must have been seen, in seconds.
    pub active_window: i64,
    /// How often a running sync checks it is still allowed ([`AUTH_RECHECK`]).
    pub auth_recheck: Duration,
}

impl BackgroundOptions {
    /// Every `minutes` (`None` for 0: off), with at most a quarter of the
    /// engine's `max_connections` background syncs at once (at least one).
    pub fn every_minutes(minutes: u32, limits: &wemailit_core::EngineLimits) -> Option<Self> {
        if minutes == 0 {
            return None;
        }
        let mut schedule =
            BackgroundSyncConfig::every(Duration::from_secs(u64::from(minutes) * 60));
        schedule.max_parallel = (limits.max_connections / 4).max(1);
        schedule.first_spread = FIRST_SYNC_SPREAD.min(schedule.interval);
        // One Inbox watcher per account, as many as the engine has watcher
        // connections for.
        schedule.max_watchers = limits.max_watchers;
        Some(Self {
            schedule,
            active_window: ACTIVE_WINDOW_SECONDS,
            auth_recheck: AUTH_RECHECK,
        })
    }
}

/// Background sync as it runs ([`crate::AppState::start_background_sync`]).
#[derive(Debug, Clone)]
pub(crate) struct Running {
    /// Where Syncs the person pressed that worked are reported.
    pub manual: ManualSyncs<Key>,
    /// What the loop publishes: which accounts sync now, when each is next.
    pub status: StatusBoard<Key>,
    /// The server's interval (`WEMAILIT_BACKGROUND_SYNC_MINUTES`): the most
    /// often a person's choice can sync.
    pub interval: Duration,
}

/// The background sync choice of person `user` (the default when none was
/// made).
///
/// # Errors
///
/// Database errors.
pub(crate) async fn choice_of(state: &AppState, user: i64) -> anyhow::Result<SyncChoice> {
    Ok(state
        .db()
        .call(move |c| store::mail_sync_choice(c, user))
        .await?
        .unwrap_or_default())
}

/// An account in background sync: its person (server user id) and account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// The person.
    pub user: i64,
    /// The account.
    pub account: AccountId,
}

/// What a person's active sessions can open.
#[derive(Debug, Clone, Default)]
struct Reach {
    /// A WeMailIt password session: everything.
    everything: bool,
    /// Mailbox Login sessions: accounts at these IMAP servers.
    checked_by: BTreeSet<String>,
}

impl Reach {
    /// The scope to open `imap` (an account's IMAP fingerprint) with, if any.
    fn scope_for(&self, imap: &str) -> Option<MailScope> {
        if self.everything {
            Some(MailScope::Everything)
        } else if self.checked_by.contains(imap) {
            Some(MailScope::CheckedBy(imap.to_owned()))
        } else {
            None
        }
    }
}

/// The people with recently active mail sessions, or with a mail window open
/// now ([`OpenWindows`]) (only `user` when given), and what their sessions can
/// open.
async fn active_people(
    state: &AppState,
    window: i64,
    user: Option<i64>,
) -> anyhow::Result<Vec<(User, Reach)>> {
    let now = state.clock().now();
    let since = now.saturating_sub(window);
    let open = state.open_windows();
    let (rows, server) = state
        .db()
        .call(move |c| {
            Ok((
                store::recent_mail_sessions(c, since, &open, now, user)?,
                store::mail_server(c)?,
            ))
        })
        .await?;
    // A single sign-on session reaches the linked mailboxes at the Mail
    // Server only (people-and-devices.html decision 22); without a stored
    // password an account is never ready, so nothing else is synced for it.
    let mail_server = server.map(|s| crate::mail::mail_server_endpoints(&s).0.fingerprint());
    let sso_prefix = store::session_method_sso("");
    let mut people: Vec<(User, Reach)> = Vec::new();
    for (person, origin) in rows {
        if people.last().is_none_or(|(u, _)| u.id != person.id) {
            people.push((person, Reach::default()));
        }
        let Some((_, reach)) = people.last_mut() else {
            continue;
        };
        if origin.method == store::SESSION_METHOD_LOCAL {
            reach.everything = true;
        } else if origin.method.starts_with(&sso_prefix) {
            if let Some(fp) = &mail_server {
                reach.checked_by.insert(fp.clone());
            }
        } else if let Some(endpoint) = origin.verified_endpoint {
            reach.checked_by.insert(endpoint);
        }
    }
    Ok(people)
}

/// The accounts `owner` unlinked (never synced).
async fn hidden_accounts(state: &AppState, owner: &str) -> anyhow::Result<Vec<i64>> {
    let owner = owner.to_owned();
    state
        .db()
        .call(move |c| store::links::hidden_accounts(c, &owner))
        .await
}

/// The stored password versions of `owner`, by account.
async fn secret_versions(state: &AppState, owner: &str) -> anyhow::Result<Vec<(i64, i64)>> {
    let owner = owner.to_owned();
    state
        .db()
        .call(move |c| store::mail_secret_versions(c, &owner))
        .await
}

/// What a running background sync started with, to check it still holds.
struct Started {
    key: Key,
    owner: String,
    imap: String,
    version: i64,
}

/// The server as a [`BackgroundHost`]. Public only for the integration tests
/// (the server starts it with [`AppState::start_background_sync`]).
#[doc(hidden)]
#[derive(Debug)]
pub struct ServerHost {
    state: AppState,
    active_window: i64,
    auth_recheck: Duration,
    /// The candidates listed last time, by person ([`merge_candidates`]).
    last: std::sync::Mutex<ByPerson>,
}

impl ServerHost {
    /// The host for `state`, with [`AUTH_RECHECK`].
    #[doc(hidden)]
    pub fn new(state: AppState, active_window: i64) -> Self {
        Self::with_recheck(state, active_window, AUTH_RECHECK)
    }

    /// The host for `state`, checking a running sync every `auth_recheck`.
    fn with_recheck(state: AppState, active_window: i64, auth_recheck: Duration) -> Self {
        Self {
            state,
            active_window,
            auth_recheck,
            last: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// The candidates of one active person (`owner`, reaching `reach`).
    ///
    /// # Errors
    ///
    /// The code of what could not be read: `store` for their stored
    /// passwords, the engine's code for their accounts.
    async fn person_candidates(
        &self,
        person: &User,
        reach: &Reach,
        owner: wemailit_core::OwnerId,
    ) -> PersonRead {
        let choice = choice_of(&self.state, person.id).await.map_err(|err| {
            tracing::warn!(error = %err, "background sync: cannot read a person's choice");
            "store"
        })?;
        // "Only When I Press Sync": none of their accounts.
        let Some(minutes) = choice.minutes() else {
            return Ok(Vec::new());
        };
        // The default follows the server's interval (`None`); the others wait
        // their own minutes when longer than it (the scheduler takes the max).
        let interval =
            (choice != SyncChoice::Every5).then(|| Duration::from_secs(u64::from(minutes) * 60));
        let owner_text = owner.as_str().to_owned();
        let versions: HashMap<i64, i64> = secret_versions(&self.state, &owner_text)
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "background sync: cannot read stored passwords");
                "store"
            })?
            .into_iter()
            .collect();
        let hidden = hidden_accounts(&self.state, &owner_text)
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "background sync: cannot read unlinked accounts");
                "store"
            })?;
        let accounts = self
            .state
            .engine()
            .for_owner(owner)
            .accounts()
            .await
            .map_err(|err| err.code.as_str())?;
        let mut out = Vec::new();
        for account in accounts {
            if hidden.contains(&account.id.0) {
                continue;
            }
            if reach
                .scope_for(&account.config.imap.fingerprint())
                .is_none()
            {
                continue;
            }
            let version = versions.get(&account.id.0).copied();
            out.push(Candidate {
                key: Key {
                    user: person.id,
                    account: account.id,
                },
                group: owner_text.clone(),
                ready: version.is_some(),
                credential: version.map_or(0, i64::cast_unsigned),
                interval,
            });
        }
        Ok(out)
    }

    /// Whether the sync that started as `started` is still allowed: the
    /// person is active with a session that reaches the account, and the
    /// stored password is still the version it started with. A database
    /// error counts as no.
    async fn still_allowed(&self, started: &Started) -> bool {
        let Ok(people) =
            active_people(&self.state, self.active_window, Some(started.key.user)).await
        else {
            return false;
        };
        let reaches = people
            .first()
            .is_some_and(|(_, reach)| reach.scope_for(&started.imap).is_some());
        if !reaches {
            return false;
        }
        // Unlinked, or its administrator is not one any more, meanwhile.
        let shown = hidden_accounts(&self.state, &started.owner)
            .await
            .is_ok_and(|h| !h.contains(&started.key.account.0));
        shown
            && secret_versions(&self.state, &started.owner)
                .await
                .is_ok_and(|v| v.contains(&(started.key.account.0, started.version)))
    }

    /// Ends when the sync that started as `started` is no longer allowed
    /// (checked every `auth_recheck`).
    async fn until_not_allowed(&self, started: &Started) {
        loop {
            tokio::time::sleep(self.auth_recheck).await;
            if !self.still_allowed(started).await {
                tracing::info!(
                    account = started.key.account.0,
                    "background sync ended: it is no longer allowed"
                );
                return;
            }
        }
    }
}

impl BackgroundHost for ServerHost {
    type Key = Key;

    /// Everyone active now; a person whose stored passwords or accounts
    /// cannot be read is skipped (keeping what was listed for them before:
    /// [`merge_candidates`]); only a failure to list the people at all is
    /// [`CandidatesUnavailable`].
    async fn candidates(&self) -> Result<Vec<Candidate<Key>>, CandidatesUnavailable> {
        let people = active_people(&self.state, self.active_window, None)
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "background sync: cannot read the active sessions");
                CandidatesUnavailable
            })?;
        let mut read = Vec::with_capacity(people.len());
        for (person, reach) in people {
            let Ok(owner) = crate::mail::owner_of(&person.public_id) else {
                continue;
            };
            read.push((
                person.id,
                self.person_candidates(&person, &reach, owner).await,
            ));
        }
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (out, keep) = merge_candidates(&last, read);
        *last = keep;
        Ok(out)
    }

    async fn sync(&self, key: Key) -> Attempt {
        let (mail, started) = match self.open(key).await {
            Ok(opened) => opened,
            Err(attempt) => return attempt,
        };
        let version = started.version;
        let Some(slot) = mail.begin_background_sync(key.account) else {
            return Attempt::Busy;
        };
        let work = async {
            tokio::select! {
                result = mail.mail().sync_account_in_background(key.account) => Some(result),
                () = self.until_not_allowed(&started) => None,
            }
        };
        // Ended (gave way to a Sync, or no longer allowed): busy, tried again
        // later, when it is checked again from the start.
        let result = slot
            .until_give_way(work)
            .await
            .flatten()
            .unwrap_or_else(|| Err(gave_way_error()));
        if let Err(e) = &result {
            if e.code == MailCode::AuthenticationFailed
                && e.auth != Some(AuthDetail::NoSavedPassword)
            {
                mail.background_password_refused(key.account, e).await;
            }
        }
        // The slot is let go before a Sync that joined answers with this; it
        // handles a refusal for the password version this sync started with.
        let attempt = slot.finish(SharedSyncResult { version, result });
        // Then the account's contacts, when due: only after mail that
        // synced, in the slot again (never beside the mail sync).
        if attempt == Attempt::Synced {
            self.sync_contacts_after(&mail, &started).await;
        }
        attempt
    }

    /// The account's Inbox watched with IMAP IDLE
    /// ([`wemailit_core::watch`]), under the same checks as a sync: checked
    /// when it starts and again every `auth_recheck` while it runs (ended
    /// cleanly when no longer allowed). A refused password is recorded as for
    /// a background sync (`mail.background_password_refused`).
    async fn watch(&self, key: Key, control: WatchControl) -> Watched {
        let (mail, started) = match self.open(key).await {
            Ok(opened) => opened,
            Err(attempt) => {
                return match attempt {
                    Attempt::Busy => Watched::Busy,
                    Attempt::Failed => Watched::Failed,
                    _ => Watched::Skipped,
                }
            }
        };
        let (control, stopper) = control.with_stopper();
        let watch = mail.mail().watch_inbox(key.account, control);
        tokio::pin!(watch);
        let (result, allowed) = tokio::select! {
            result = &mut watch => (result, true),
            () = self.until_not_allowed(&started) => {
                // Ended cleanly (`DONE`, `LOGOUT`, each bounded), and dropped
                // if it takes longer than those: the access has ended.
                stopper.stop();
                match tokio::time::timeout(WATCH_END_WAIT, &mut watch).await {
                    Ok(result) => (result, false),
                    Err(_) => return Watched::Skipped,
                }
            }
        };
        if let Err(e) = &result {
            // Also when it ended because the access ended: a refusal that
            // came at the same time is recorded, not lost.
            if e.code == MailCode::AuthenticationFailed
                && e.auth != Some(AuthDetail::NoSavedPassword)
            {
                mail.background_password_refused(key.account, e).await;
                return Watched::PasswordRefused;
            }
        }
        if allowed {
            Watched::of(&result)
        } else {
            Watched::Skipped
        }
    }
}

impl ServerHost {
    /// The checks before a background sync or watcher of `key`: the person
    /// is active with a session that reaches the account (checked again now:
    /// they may have signed out since the list), has not chosen "Only When I
    /// Press Sync", and the account has a stored password. The person's mail
    /// access and what it started with, or how the attempt went.
    async fn open(&self, key: Key) -> Result<(MailAccess, Started), Attempt> {
        let people = match active_people(&self.state, self.active_window, Some(key.user)).await {
            Ok(people) => people,
            Err(err) => {
                tracing::warn!(error = %err, "background sync: cannot read the active sessions");
                return Err(Attempt::Failed);
            }
        };
        let Some((person, reach)) = people.into_iter().next() else {
            return Err(Attempt::Skipped);
        };
        let Ok(owner) = crate::mail::owner_of(&person.public_id) else {
            return Err(Attempt::Skipped);
        };
        // Checked again too: they may have chosen "Only When I Press Sync".
        match choice_of(&self.state, person.id).await {
            Ok(SyncChoice::Manual) => return Err(Attempt::Skipped),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(error = %err, "background sync: cannot read a person's choice");
                return Err(Attempt::Busy);
            }
        }
        let Ok(accounts) = self
            .state
            .engine()
            .for_owner(owner.clone())
            .accounts()
            .await
        else {
            return Err(Attempt::Failed);
        };
        let Some(account) = accounts.into_iter().find(|a| a.id == key.account) else {
            return Err(Attempt::Skipped);
        };
        let imap = account.config.imap.fingerprint();
        let Some(scope) = reach.scope_for(&imap) else {
            return Err(Attempt::Skipped);
        };
        let owner_text = owner.as_str().to_owned();
        let versions = match secret_versions(&self.state, &owner_text).await {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "background sync: cannot read stored passwords");
                return Err(Attempt::Failed);
            }
        };
        let Some(version) = versions
            .iter()
            .find(|(a, _)| *a == key.account.0)
            .map(|(_, v)| *v)
        else {
            return Err(Attempt::Skipped);
        };
        let now = self.state.clock().now();
        let Ok(hidden) = hidden_accounts(&self.state, &owner_text).await else {
            return Err(Attempt::Failed);
        };
        if hidden.contains(&key.account.0) {
            return Err(Attempt::Skipped);
        }
        let Ok(mail) = MailAccess::new(
            &self.state,
            &person,
            &scope,
            &hidden,
            versions,
            now,
            None,
            None,
        ) else {
            return Err(Attempt::Skipped);
        };
        let started = Started {
            key,
            owner: owner_text,
            imap,
            version,
        };
        Ok((mail, started))
    }
    /// The contacts sync of the account `started` synced the mail of, in the
    /// person's sync slot taken again: skipped when a Sync was pressed
    /// meanwhile (the slot is taken or a press waits), ended when one is
    /// pressed now or the sync is no longer allowed. Its outcome never
    /// touches the mail schedule or the stored password (the engine keeps
    /// its own waits: [`wemailit_core::contacts::CONTACTS_BACKGROUND_RETRY`]).
    async fn sync_contacts_after(&self, mail: &MailAccess, started: &Started) {
        let account = started.key.account;
        let Some(slot) = mail.begin_background_contacts(account) else {
            return;
        };
        // Contacts first, then the calendars (once the person asked for
        // them), one after the other in the same slot: the person's
        // connections are shared with mail.
        let work = async {
            tokio::select! {
                result = async {
                    let contacts = mail.mail().sync_contacts_in_background(account).await;
                    let calendars = mail.mail().sync_calendars_in_background(account).await;
                    // Then the person's subscribed calendars that are due
                    // (read by this server from their sites, never the mail
                    // server; a few a pass, the rest at the next one).
                    let subscriptions = mail.mail().refresh_due_subscriptions().await;
                    (contacts, calendars, subscriptions)
                } => Some(result),
                () = self.until_not_allowed(started) => None,
            }
        };
        if let Some((contacts, calendars, subscriptions)) =
            slot.until_give_way(work).await.flatten()
        {
            match subscriptions {
                Ok(done) if done.refreshed + done.failed > 0 => tracing::debug!(
                    account = account.0,
                    refreshed = done.refreshed,
                    failed = done.failed,
                    "background calendar subscriptions refreshed"
                ),
                Ok(_) => {}
                Err(e) => tracing::warn!(
                    account = account.0,
                    code = e.code.as_str(),
                    "background calendar subscriptions failed"
                ),
            }
            match contacts {
                Ok(ContactsBackground::Ran(_)) => {
                    tracing::debug!(account = account.0, "background contacts sync ran");
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(
                    account = account.0,
                    code = e.code.as_str(),
                    "background contacts sync failed"
                ),
            }
            match calendars {
                Ok(CalendarBackground::Ran(_)) => {
                    tracing::debug!(account = account.0, "background calendar sync ran");
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(
                    account = account.0,
                    code = e.code.as_str(),
                    "background calendar sync failed"
                ),
            }
        } else {
            tracing::debug!(account = account.0, "background contacts sync gave way");
        }
        drop(slot);
    }
}

/// One person's candidates as read now: `Ok`, or the error code of what could
/// not be read.
type PersonRead = Result<Vec<Candidate<Key>>, &'static str>;

/// The candidates listed per person.
type ByPerson = HashMap<i64, Vec<Candidate<Key>>>;

/// The candidates of everyone listed, from what was read now (`read`, by
/// person) and what was listed before (`previous`): a person whose accounts or
/// stored passwords could not be read keeps the candidates listed before (so
/// the schedule keeps their accounts as they were), or none if there were
/// none. Returns the candidates and what to keep for next time.
fn merge_candidates(
    previous: &ByPerson,
    read: Vec<(i64, PersonRead)>,
) -> (Vec<Candidate<Key>>, ByPerson) {
    let mut out = Vec::new();
    let mut keep = HashMap::new();
    for (user, list) in read {
        let list = match list {
            Ok(list) => list,
            Err(code) => {
                tracing::error!(
                    user,
                    code,
                    "background sync: cannot read a person's accounts; their schedule is kept"
                );
                match previous.get(&user) {
                    Some(before) => before.clone(),
                    None => continue,
                }
            }
        };
        out.extend(list.iter().cloned());
        keep.insert(user, list);
    }
    (out, keep)
}

/// Starts background sync for `state` on the current Tokio runtime.
pub(crate) fn spawn(state: &AppState, options: &BackgroundOptions) -> BackgroundSync<Key> {
    let host = Arc::new(ServerHost::with_recheck(
        state.clone(),
        options.active_window,
        options.auth_recheck,
    ));
    tracing::info!(
        interval_minutes = options.schedule.interval.as_secs() / 60,
        active_window_minutes = options.active_window / 60,
        "background mail sync is on"
    );
    BackgroundSync::spawn(
        host,
        options.schedule.clone(),
        &tokio::runtime::Handle::current(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_minutes_is_off_and_background_takes_a_quarter_of_the_connections() {
        let limits = wemailit_core::EngineLimits::default();
        assert_eq!(BackgroundOptions::every_minutes(0, &limits), None);
        let o = BackgroundOptions::every_minutes(5, &limits).unwrap();
        assert_eq!(o.schedule.interval, Duration::from_secs(300));
        assert_eq!(o.schedule.max_parallel, 16);
        assert_eq!(o.schedule.first_spread, Duration::from_secs(10));
        assert_eq!(o.active_window, 30 * 60);
        assert_eq!(o.auth_recheck, Duration::from_secs(15));
        assert_eq!(o.schedule.validate(), Ok(()));
        let mut small = limits.clone();
        small.max_connections = 2;
        assert_eq!(
            BackgroundOptions::every_minutes(1, &small)
                .unwrap()
                .schedule
                .max_parallel,
            1
        );
        let day = BackgroundOptions::every_minutes(MAX_MINUTES, &limits).unwrap();
        assert_eq!(day.schedule.validate(), Ok(()));
    }

    /// A window counts as open for 3 minutes after it last asked, and only
    /// the first ask of an open window says it was opened.
    #[test]
    fn a_window_is_open_until_it_has_not_asked_for_three_minutes() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let mut w = OpenWindows::default();
        assert!(w.note(a, 1000));
        assert!(!w.note(a, 1010));
        assert_eq!(w.open(1010 + OPEN_WINDOW_SECONDS), HashSet::from([a]));
        assert!(w.open(1011 + OPEN_WINDOW_SECONDS).is_empty());
        assert!(w.note(b, 1011 + OPEN_WINDOW_SECONDS));
        assert_eq!(w.0.len(), 1, "the closed one is forgotten");
        assert!(w.note(a, 1012 + OPEN_WINDOW_SECONDS), "opened again");
    }

    fn candidate(user: i64, account: i64) -> Candidate<Key> {
        Candidate {
            key: Key {
                user,
                account: AccountId(account),
            },
            group: format!("user:{user}"),
            ready: true,
            credential: 7,
            interval: None,
        }
    }

    /// A person whose stored passwords or accounts cannot be read is skipped:
    /// the others are listed, and they keep what was listed for them before
    /// (so the schedule keeps their accounts as they were).
    #[test]
    fn a_person_who_cannot_be_read_is_skipped_and_keeps_their_candidates() {
        let (out, last) = merge_candidates(
            &HashMap::new(),
            vec![
                (1, Ok(vec![candidate(1, 10), candidate(1, 11)])),
                (2, Ok(vec![candidate(2, 20)])),
                (3, Err("store")),
            ],
        );
        assert_eq!(out.len(), 3);
        assert!(!last.contains_key(&3), "nothing listed for them before");
        let (out, next) = merge_candidates(
            &last,
            vec![(1, Err("store")), (2, Ok(Vec::new())), (3, Ok(Vec::new()))],
        );
        assert_eq!(out, vec![candidate(1, 10), candidate(1, 11)]);
        assert_eq!(next[&1], last[&1]);
        assert_eq!(next[&2], Vec::new());
        // People no longer active are forgotten.
        let (out, next) = merge_candidates(&next, vec![(2, Err("internal"))]);
        assert_eq!(out, Vec::new());
        assert_eq!(next.keys().copied().collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn a_reach_opens_what_its_sessions_can() {
        let everything = Reach {
            everything: true,
            checked_by: BTreeSet::new(),
        };
        assert_eq!(everything.scope_for("imap-a"), Some(MailScope::Everything));
        let mailbox = Reach {
            everything: false,
            checked_by: ["imap-a".to_owned()].into_iter().collect(),
        };
        assert_eq!(
            mailbox.scope_for("imap-a"),
            Some(MailScope::CheckedBy("imap-a".into()))
        );
        assert_eq!(mailbox.scope_for("imap-b"), None);
        assert_eq!(Reach::default().scope_for("imap-a"), None);
    }
}
