//! Send Later and Snooze while people are signed out
//! (design/mockups/send-later-snooze.html D8, D12, D24, D31, D32).
//!
//! Every [`TICK`] (30 seconds) the worker ([`run_once`]):
//!
//! 1. Ends the claims of sends left by a stopped worker
//!    ([`wemailit_core::OwnerHandle::release_stale_send`]): waiting again
//!    only when the message was never handed to the mail server, otherwise
//!    May Have Been Sent (never sent again by itself).
//! 2. With the administrator's switch Send And Wake Mail While People Are
//!    Signed Out off (D31), stops there: nothing is claimed, held or woken;
//!    waiting messages are listed as Paused By Your Administrator and go on
//!    by themselves once it is on again.
//! 3. Takes the scheduled messages that are due, fairly across people
//!    (every person's oldest first), and starts one message per person per
//!    round, none for a person still in flight from an earlier round; at
//!    most [`OWNERS_AT_ONCE`] people at once, each message within
//!    [`ITEM_LIMIT`]. The rounds do not wait for that work, so one person's
//!    slow send never holds up anyone else (re-review R1). For each,
//!    **before anything is sent**, it checks
//!    (`check_item`):
//!    - the person exists and is not blocked (`users.disabled`), the mailbox
//!      is still linked (not unlinked), and its account is still in the
//!      reach the session had when it was scheduled (the same IMAP server
//!      for a Mailbox Login or single sign-on session; for single sign-on
//!      the Mail Server is still that server, and the person still has a
//!      linked identity of a provider still set up), else Held (D32);
//!    - the mark of the person's credentials kept with the item
//!      ([`credential_mark`]) still matches, else **Held For Your Check**;
//!    - a mailbox password is saved, else No Password (D8);
//!    - the person's sending limits have room for every recipient of the
//!      copy (D14), else it is tried again later (Limits);
//!    - right before the hand-off, the mark once more (re-review N1).
//!
//!    A held message is **Not Sent** (or Held For Your Check) and never sent
//!    by itself: the person decides (Send Now, Change Time, Keep As Draft,
//!    or Resume All for held ones) once signed in again.
//!    An allowed one is sent through the person's own mail access, restricted
//!    exactly as their session was ([`MailAccess`]), by
//!    [`wemailit_core::OwnerHandle::run_scheduled_send`], which claims it in
//!    one conditional write first (two workers, or a restart, never both
//!    send it) and sends only the exact scheduled copy.
//! 4. Wakes the snoozed mail that is due (D24), as fairly and under the same
//!    checks (a snooze of a blocked person or an unlinked mailbox waits),
//!    and every [`REPLY_EVERY`] ticks brings back early the snoozes that got
//!    a new reply (D25), paging through every person with snoozed mail.
//!
//! When a person's WeMailIt password is changed or reset, they sign in with
//! a recovery code, an administrator makes a password link or resets
//! two-step for them, or they use Sign Out Everywhere, [`hold_for_check`]
//! holds their waiting messages at once (M5).
//!
//! The audit log records each scheduled message sent or held
//! (`mail.send_later_sent`, `mail.send_later_held`; actor `send-later`) with
//! the account and item ids only: never a subject, recipient, password or
//! token.

use std::time::Duration;

use wemailit_core::later::{
    HandOffCheck, HostCheck, ScheduleProblem, ScheduledRun, SendBudget, SendChecks,
};
use wemailit_core::{DueItem, OwnerId};

use crate::api::mail::{MailAccess, MailScope};
use crate::store::{self, NewAudit, User};
use crate::AppState;

/// How often the worker looks for due items.
pub const TICK: Duration = Duration::from_secs(30);

/// Every how many ticks snoozes are checked for new replies (5 minutes).
pub const REPLY_EVERY: u32 = 10;

/// The most items of each kind handled per tick.
const PER_TICK: usize = 50;

/// The audit log actor of the worker.
pub const ACTOR: &str = "send-later";

/// The reach kept with an item made in a WeMailIt password session.
pub const SCOPE_EVERYTHING: &str = "everything";
/// The prefix of the reach of a Mailbox Login session (then the IMAP
/// fingerprint).
pub const SCOPE_CHECKED: &str = "checked:";
/// The prefix of the reach of a single sign-on session.
pub const SCOPE_SSO: &str = "sso:";

/// Whether the administrator's switch (D31) is on.
///
/// # Errors
///
/// The store failed.
pub async fn switch_on(state: &AppState) -> anyhow::Result<bool> {
    Ok(state
        .db()
        .call(|c| store::general(c))
        .await?
        .send_while_away)
}

/// The most owners worked on at once, for each kind of work (M4); never two
/// items of one owner at once.
pub const OWNERS_AT_ONCE: usize = 4;

/// The longest one item (its checks, its send or wake) may take in the
/// worker, below the stale-claim rule
/// ([`wemailit_core::later::STALE_CLAIM_SECS`]); the engine itself ends a
/// send after [`wemailit_core::later::SEND_LIMIT_SECS`].
pub const ITEM_LIMIT: Duration = Duration::from_mins(12);

/// What is kept with an item: the session's reach and the mark of the
/// person's credentials when it was made (M5), as `<scope>#<mark>`.
pub fn stamp(scope: &str, mark: &str) -> String {
    format!("{scope}#{mark}")
}

/// The mark of everything whose change holds a person's scheduled messages
/// For Your Check (M5): their WeMailIt password (changed, reset, or stopped
/// by an administrator's password link), an administrator's password link
/// made for them, an administrator's reset of their
/// two-step verification, their recovery codes (one used to sign in, or new
/// ones), their last Sign Out Everywhere, and the version of each saved
/// mailbox password (a new version only when the password itself changed).
/// Only numbers and times: never a secret, a hash of one, or a code.
///
/// # Errors
///
/// The store failed.
pub fn credential_mark(
    c: &wemailit_sql::Conn,
    user_id: i64,
    owner: &str,
) -> anyhow::Result<String> {
    use wemailit_sql::{params, OptionalExt};
    let password: Option<(i64, Option<i64>)> = c
        .query_row(
            "SELECT changed_at, stopped_at FROM password_credentials WHERE user_id = ?1",
            params![user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let reset: Option<Option<i64>> = c
        .query_row(
            "SELECT two_step_reset_at FROM users WHERE id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?;
    let (codes, newest): (i64, i64) = c.query_row(
        "SELECT COUNT(*), COALESCE(MAX(created_at), 0) FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // An administrator's password link (also one made with the server
    // command, which cannot reach the worker).
    let link: i64 = c.query_row(
        "SELECT COALESCE(MAX(created_at), 0) FROM account_password_links WHERE user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )?;
    // Sign Out Everywhere (re-review N2): the time of the person's last one,
    // from their own audit entries (found through the `actor` index). Once
    // the audit log no longer keeps any, the mark changes and holds their
    // messages: a false hold, never a missed one.
    let signed_out: i64 = c.query_row(
        "SELECT COALESCE(MAX(a.at), 0) FROM audit_log a JOIN users u ON u.email = a.actor
          WHERE u.id = ?1 AND a.actor_user_id = ?1 AND a.action = 'account.session_signed_out'
            AND a.details LIKE '%\"allOthers\":true%'",
        params![user_id],
        |r| r.get(0),
    )?;
    let mut versions = store::mail_secret_versions(c, owner)?;
    versions.sort_unstable();
    let versions: Vec<String> = versions.iter().map(|(a, v)| format!("{a}:{v}")).collect();
    let (changed, stopped) = password.unwrap_or((0, None));
    Ok(format!(
        "p{changed}.{}.l{link}.t{}.r{codes}.{newest}.s{signed_out}.m{}",
        stopped.unwrap_or(0),
        reset.flatten().unwrap_or(0),
        versions.join(",")
    ))
}

/// Whether person `user_id` can still sign in with single sign-on: an
/// identity still linked to them, of a provider still set up (L6).
fn sso_sign_in_left(c: &wemailit_sql::Conn, user_id: i64) -> anyhow::Result<bool> {
    use wemailit_sql::params;
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM sso_identities i JOIN sso_providers p ON p.public_id = i.provider_id
          WHERE i.user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// The stamp for an item a session of person `user_id` makes now.
///
/// # Errors
///
/// The store failed.
pub async fn current_stamp(
    state: &AppState,
    user_id: i64,
    owner: &OwnerId,
    scope: &str,
) -> anyhow::Result<String> {
    let owner = owner.as_str().to_owned();
    let mark = state
        .db()
        .call(move |c| credential_mark(c, user_id, &owner))
        .await?;
    Ok(stamp(scope, &mark))
}

/// Holds For Your Check every waiting scheduled message of person `user_id`
/// (M5): called when their WeMailIt password is changed or reset, they sign
/// in with a recovery code, an administrator makes a password link or
/// resets two-step for them, or they use Sign Out Everywhere. Never fails
/// the caller: a missed hold is still caught at send time by the mark.
pub async fn hold_for_check(state: &AppState, user_id: i64) {
    let user = match state
        .db()
        .call(move |c| store::user_by_id(c, user_id))
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(error = %err, "send later: cannot read a person to hold their messages");
            return;
        }
    };
    let Ok(owner) = crate::mail::owner_of(&user.public_id) else {
        return;
    };
    if let Err(err) = state
        .engine()
        .for_owner(owner)
        .hold_scheduled_for_check()
        .await
    {
        tracing::warn!(
            code = err.code.as_str(),
            "send later: cannot hold a person's messages"
        );
    }
}

/// The scope an item was made under, from what [`MailAccess::host_scope`]
/// kept (before the mark).
fn parse_scope(kept: &str) -> Option<MailScope> {
    let kept = kept.split_once('#').map_or(kept, |(scope, _)| scope);
    if kept == SCOPE_EVERYTHING {
        Some(MailScope::Everything)
    } else if let Some(fp) = kept.strip_prefix(SCOPE_CHECKED) {
        Some(MailScope::CheckedBy(fp.to_owned()))
    } else {
        kept.strip_prefix(SCOPE_SSO)
            .map(|fp| MailScope::SingleSignOn(fp.to_owned()))
    }
}

/// The person an owner names (`user:<public id>`).
async fn person_of(state: &AppState, owner: &OwnerId) -> anyhow::Result<Option<User>> {
    let Some(public_id) = owner.as_str().strip_prefix("user:") else {
        return Ok(None);
    };
    let public_id = public_id.to_owned();
    state
        .db()
        .call(move |c| store::user_by_public_id(c, &public_id))
        .await
}

/// What the worker may do for one item: hold it (with why), or act through
/// this mail access.
enum Checked {
    Hold(ScheduleProblem),
    /// Allowed, with the person's mail access and their id (re-review W2:
    /// the last check before the hand-off needs the id, read once here).
    Act(Box<MailAccess>, i64),
}

/// The checks before an item of `item.owner` is sent (`send`) or woken
/// while the person is away (see the module docs).
async fn check_item(
    state: &AppState,
    item: &DueItem,
    on: bool,
    send: bool,
) -> anyhow::Result<Checked> {
    if !on {
        return Ok(Checked::Hold(ScheduleProblem::PausedByAdministrator));
    }
    let Some(person) = person_of(state, &item.owner).await? else {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    };
    if person.disabled {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    }
    let Some(scope) = parse_scope(&item.host_scope) else {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    };
    let owner_text = item.owner.as_str().to_owned();
    let user_id = person.id;
    let (hidden, versions, server, mark, sso_ok) = {
        let owner = owner_text.clone();
        state
            .db()
            .call(move |c| {
                Ok((
                    store::links::hidden_accounts(c, &owner)?,
                    store::mail_secret_versions(c, &owner)?,
                    store::mail_server(c)?,
                    credential_mark(c, user_id, &owner)?,
                    sso_sign_in_left(c, user_id)?,
                ))
            })
            .await?
    };
    // A single sign-on item needs that way in still there (L6): an identity
    // still linked, with its provider still set up.
    if matches!(scope, MailScope::SingleSignOn(_)) && !sso_ok {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    }
    if hidden.contains(&item.account.0) {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    }
    let account = state
        .engine()
        .for_owner(item.owner.clone())
        .accounts()
        .await
        .map_err(|e| anyhow::anyhow!("reading accounts: {}", e.code.as_str()))?
        .into_iter()
        .find(|a| a.id == item.account);
    let Some(account) = account else {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    };
    let imap = account.config.imap.fingerprint();
    let reaches = match &scope {
        MailScope::Everything => true,
        MailScope::CheckedBy(fp) => *fp == imap,
        MailScope::SingleSignOn(fp) => {
            let current = server.map(|s| crate::mail::mail_server_endpoints(&s).0.fingerprint());
            *fp == imap && current.as_deref() == Some(fp.as_str())
        }
    };
    if !reaches {
        return Ok(Checked::Hold(ScheduleProblem::Held));
    }
    if !versions.iter().any(|(a, _)| *a == item.account.0) {
        return Ok(Checked::Hold(ScheduleProblem::NoPassword));
    }
    // Held For Your Check (M5): the person's credentials changed since it
    // was made. Pinned here, at send time, so a missed event still holds;
    // checked last, so a blocked person, an unlinked mailbox or a missing
    // password say so first.
    let kept_mark = item.host_scope.split_once('#').map(|(_, m)| m);
    if send && kept_mark != Some(mark.as_str()) {
        return Ok(Checked::Hold(ScheduleProblem::CredentialsChanged));
    }
    let now = state.clock().now();
    let mail = MailAccess::new(state, &person, &scope, &hidden, versions, now, None, None)?;
    Ok(Checked::Act(Box::new(mail), user_id))
}

/// Records what the worker did with a scheduled message (ids only).
async fn audit(state: &AppState, person: Option<i64>, action: &'static str, item: &DueItem) {
    let now = state.clock().now();
    let details = serde_json::json!({ "account": item.account.0, "item": item.id });
    let result = state
        .db()
        .call(move |c| {
            store::audit(
                c,
                &NewAudit {
                    actor_user_id: person,
                    actor: ACTOR,
                    action,
                    client_ip: None,
                    details,
                },
                now,
            )
        })
        .await;
    if let Err(err) = result {
        tracing::warn!(error = %err, "send later: cannot write the audit log");
    }
}

/// The last check before the hand-off of `item` (re-review N1): the mark of
/// person `user_id`'s credentials still the one kept with it. A store error
/// holds it too (fails closed).
fn mark_still(state: &AppState, item: &DueItem, user_id: i64) -> HandOffCheck {
    let state = state.clone();
    let owner = item.owner.as_str().to_owned();
    let kept = item.host_scope.split_once('#').map(|(_, m)| m.to_owned());
    std::sync::Arc::new(move || {
        let (state, owner, kept) = (state.clone(), owner.clone(), kept.clone());
        Box::pin(async move {
            let now = state
                .db()
                .call(move |c| credential_mark(c, user_id, &owner))
                .await;
            matches!((now, kept), (Ok(now), Some(kept)) if now == kept)
        })
    })
}

/// One due scheduled message: checked, then held or sent.
async fn send_one(state: &AppState, item: &DueItem) {
    let checked = match check_item(state, item, true, true).await {
        Ok(c) => c,
        Err(err) => {
            // Not decided now: tried at the next tick (nothing claimed).
            tracing::warn!(error = %err, item = item.id, "send later: cannot check an item");
            return;
        }
    };
    // For the audit log only; the checks use the id `check_item` read.
    let person = match &checked {
        Checked::Act(_, user_id) => Some(*user_id),
        Checked::Hold(_) => person_of(state, &item.owner)
            .await
            .ok()
            .flatten()
            .map(|p| p.id),
    };
    match checked {
        Checked::Hold(problem) => {
            let handle = state.engine().for_owner(item.owner.clone());
            match handle
                .run_scheduled_send(item.id, HostCheck::Hold(problem), None)
                .await
            {
                Ok(ScheduledRun::NotSent { .. }) => {
                    audit(state, person, "mail.send_later_held", item).await;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(
                    code = err.code.as_str(),
                    item = item.id,
                    "send later: cannot hold an item"
                ),
            }
        }
        Checked::Act(mail, user_id) => {
            // The person's sending limits, with every recipient of the exact
            // copy (M1), as an ordinary send.
            let budget_mail = mail.clone();
            let budget: SendBudget =
                std::sync::Arc::new(move |n| budget_mail.check_send_budget(n).is_ok());
            // The mark once more, right before the hand-off (re-review N1),
            // always (W2): a change since the checks above, or a store error,
            // holds it For Your Check.
            let checks = SendChecks {
                budget,
                hand_off: Some(mark_still(state, item, user_id)),
            };
            match mail
                .mail()
                .run_scheduled_send(item.id, HostCheck::Allowed, Some(checks))
                .await
            {
                Ok(ScheduledRun::Sent { recipients, .. }) => {
                    mail.count_send(recipients);
                    audit(state, person, "mail.send_later_sent", item).await;
                }
                Ok(ScheduledRun::NotSent { item: after }) => {
                    tracing::info!(
                        item = item.id,
                        state = ?after.state,
                        problem = ?after.problem,
                        "send later: a scheduled message was not sent"
                    );
                    if after.state == wemailit_core::later::ScheduleState::NotSent
                        || after.state == wemailit_core::later::ScheduleState::Held
                    {
                        audit(state, person, "mail.send_later_held", item).await;
                    }
                }
                Ok(ScheduledRun::NotDue) => {}
                Err(err) => tracing::warn!(
                    code = err.code.as_str(),
                    item = item.id,
                    "send later: a scheduled send failed"
                ),
            }
        }
    }
}

/// One due snooze: woken through the person's own mail access, or left to
/// wait when it may not be (the person blocked, the mailbox unlinked).
async fn wake_one(state: &AppState, item: &DueItem) {
    match check_item(state, item, true, false).await {
        Ok(Checked::Act(mail, _)) => {
            if let Err(err) = mail.mail().run_snooze_wake(item.id).await {
                tracing::info!(
                    code = err.code.as_str(),
                    item = item.id,
                    "snooze: not woken now; tried again later"
                );
            }
        }
        Ok(Checked::Hold(_)) => {}
        Err(err) => tracing::warn!(error = %err, item = item.id, "snooze: cannot check an item"),
    }
}

/// The kinds of work of the worker, each with its own places
/// ([`OWNERS_AT_ONCE`]) and its own owners in flight.
#[derive(Clone, Copy)]
enum Work {
    Send = 0,
    Wake = 1,
    Replies = 2,
}

impl Work {
    fn name(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Wake => "wake",
            Self::Replies => "replies",
        }
    }
}

/// The places of each kind of work: at most [`OWNERS_AT_ONCE`] owners at
/// once, across rounds.
static PLACES: std::sync::LazyLock<[std::sync::Arc<tokio::sync::Semaphore>; 3]> =
    std::sync::LazyLock::new(|| {
        std::array::from_fn(|_| std::sync::Arc::new(tokio::sync::Semaphore::new(OWNERS_AT_ONCE)))
    });

/// The owners with an item of each kind of work being worked on (R1): a
/// round skips them, so one person's slow item never holds up the rounds of
/// everyone else, and a person never has two at once.
static IN_FLIGHT: std::sync::LazyLock<std::sync::Mutex<[std::collections::HashSet<String>; 3]>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Default::default()));

/// An owner's place in [`IN_FLIGHT`], given back when dropped (also when
/// the task is ended by [`ITEM_LIMIT`] or a shutdown).
struct InFlight(Work, String);

impl InFlight {
    /// The owner's place, or `None` when the owner is in flight already.
    ///
    /// The lock is let go before a guard is made: a guard dropped while it
    /// is held would take it again in `drop` and wait for itself for ever
    /// (the hang of the first version, which built the guard with
    /// `then_some` even for an owner in flight).
    fn take(work: Work, owner: &OwnerId) -> Option<Self> {
        let owner = owner.as_str().to_owned();
        let fresh = IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[work as usize]
            .insert(owner.clone());
        fresh.then(|| Self(work, owner))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[self.0 as usize]
            .remove(&self.1);
    }
}

/// A task ended when this is dropped: an item's task never outlives the
/// task that holds its owner's in-flight entry and place.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Starts the work on `items` (M4, re-review R1): **one item per owner per
/// round** (an owner's next ones wait for the next round), none for an owner
/// still in flight from an earlier round, at most [`OWNERS_AT_ONCE`] owners
/// at once (the others wait for a place, in turn), each item within [`ITEM_LIMIT`].
/// Returns at once: the tasks go on across rounds, so a slow person never
/// holds up the next round of anyone else. The handles are for
/// [`run_once`], which waits for them.
fn start_fairly<F, Fut>(
    state: &AppState,
    items: Vec<DueItem>,
    work: Work,
    one: F,
) -> Vec<tokio::task::JoinHandle<()>>
where
    F: Fn(AppState, DueItem) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    start_each(state, items, work, &PLACES[work as usize], ITEM_LIMIT, one)
}

/// [`start_fairly`] with its context, places and item limit given (the
/// unit tests use their own).
fn start_each<C, F, Fut>(
    ctx: &C,
    items: Vec<DueItem>,
    work: Work,
    places: &std::sync::Arc<tokio::sync::Semaphore>,
    limit: Duration,
    one: F,
) -> Vec<tokio::task::JoinHandle<()>>
where
    C: Clone + Send + 'static,
    F: Fn(C, DueItem) -> Fut + Clone + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut seen: std::collections::HashSet<OwnerId> = std::collections::HashSet::new();
    let mut started = Vec::new();
    for item in items {
        if !seen.insert(item.owner.clone()) {
            continue;
        }
        let Some(flight) = InFlight::take(work, &item.owner) else {
            continue;
        };
        let (ctx, one, places) = (ctx.clone(), one.clone(), places.clone());
        started.push(tokio::spawn(async move {
            let _flight = flight;
            // The owner keeps their turn in the line until a place is free
            // (re-review W1): the semaphore is first come first served and is
            // never closed, and every place is given back within the limit,
            // so the wait ends. The wait holds nothing but the owner's
            // in-flight entry.
            let Ok(_place) = places.acquire_owned().await else {
                return;
            };
            let id = item.id;
            // The item in a task of its own, so a panic is seen and logged
            // (W3; ids only); ended with this task (`AbortOnDrop`).
            let mut inner = AbortOnDrop(tokio::spawn(one(ctx, item)));
            match tokio::time::timeout(limit, &mut inner.0).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!(
                    item = id,
                    what = work.name(),
                    panicked = err.is_panic(),
                    "send later: an item's task failed"
                ),
                Err(_) => tracing::warn!(
                    item = id,
                    what = work.name(),
                    "send later: an item took too long"
                ),
            }
        }));
    }
    started
}

/// The longest [`run_once`] (tests) waits for one task. A task still running
/// then is ended (its claim, if any, is settled by the stale-claim rule).
const TASK_WAIT: Duration = Duration::from_mins(25);

/// Waits for the tasks `start_fairly` started, each at most [`TASK_WAIT`].
async fn wait_for(tasks: Vec<tokio::task::JoinHandle<()>>) {
    for mut task in tasks {
        match tokio::time::timeout(TASK_WAIT, &mut task).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "send later: a worker task failed"),
            Err(_) => {
                task.abort();
                tracing::warn!("send later: a worker task did not end in time; ended");
            }
        }
    }
}

/// Where the new-reply check goes on from (the owner last checked).
static REPLY_CURSOR: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// One round of the worker (see the module docs), waiting for the work it
/// started. `replies`: also look for new replies to snoozed mail (D25).
///
/// Public for the integration tests.
#[doc(hidden)]
pub async fn run_once(state: &AppState, replies: bool) {
    wait_for(start_round(state, replies).await).await;
}

/// One round of the worker: starts the work that is due and returns without
/// waiting for it (re-review R1); the tasks are returned for [`run_once`].
///
/// Public for the integration tests.
#[doc(hidden)]
pub async fn start_round(state: &AppState, replies: bool) -> Vec<tokio::task::JoinHandle<()>> {
    let engine = state.engine();
    let mut started = Vec::new();
    // The engine's own clock (it checks each claim against the real time).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let on = match switch_on(state).await {
        Ok(on) => on,
        Err(err) => {
            tracing::warn!(error = %err, "send later: cannot read the administrator's switch");
            return started;
        }
    };
    match engine.stale_scheduled(now).await {
        Ok(left) => {
            for item in left {
                let handle = engine.for_owner(item.owner.clone());
                if let Err(err) = handle.release_stale_send(item.id).await {
                    tracing::warn!(
                        code = err.code.as_str(),
                        item = item.id,
                        "send later: cannot end a stale claim"
                    );
                }
            }
        }
        Err(err) => tracing::warn!(error = %err, "send later: cannot list stale claims"),
    }
    // Switched off (D31): nothing is claimed or held. Waiting messages stay
    // waiting (listed as Paused By Your Administrator) and go on by
    // themselves once it is on again, within the usual hour (L8).
    if !on {
        return started;
    }
    match engine.due_scheduled(now, PER_TICK).await {
        Ok(due) => {
            started.extend(start_fairly(
                state,
                due,
                Work::Send,
                |state, item| async move {
                    send_one(&state, &item).await;
                },
            ));
        }
        Err(err) => tracing::warn!(error = %err, "send later: cannot list due messages"),
    }
    match engine.due_snoozes(now, PER_TICK).await {
        Ok(due) => {
            started.extend(start_fairly(
                state,
                due,
                Work::Wake,
                |state, item| async move {
                    wake_one(&state, &item).await;
                },
            ));
        }
        Err(err) => tracing::warn!(error = %err, "snooze: cannot list due snoozes"),
    }
    if replies {
        let after = REPLY_CURSOR
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match engine.snooze_owners(after, PER_TICK).await {
            Ok(owners) => {
                // Next time from the last owner of this page, or from the
                // start once every owner had a turn.
                let next = if owners.len() < PER_TICK {
                    String::new()
                } else {
                    owners
                        .last()
                        .map_or_else(String::new, |i| i.owner.as_str().to_owned())
                };
                *REPLY_CURSOR
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
                started.extend(start_fairly(
                    state,
                    owners,
                    Work::Replies,
                    |state, item| async move {
                        if let Ok(Checked::Act(mail, _)) =
                            check_item(&state, &item, true, false).await
                        {
                            if let Err(err) = mail.mail().wake_for_replies().await {
                                tracing::info!(
                                    code = err.code.as_str(),
                                    "snooze: new replies not checked now"
                                );
                            }
                        }
                    },
                ));
            }
            Err(err) => tracing::warn!(error = %err, "snooze: cannot list snoozes"),
        }
    }
    started
}

/// Starts the worker on the current Tokio runtime.
pub fn spawn(state: &AppState) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut n: u32 = 0;
        loop {
            tick.tick().await;
            // Not waited for (R1): the work goes on across ticks, each
            // owner at most once at a time.
            drop(start_round(&state, n.is_multiple_of(REPLY_EVERY)).await);
            n = n.wrapping_add(1);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_scopes_read_back() {
        assert_eq!(parse_scope("everything"), Some(MailScope::Everything));
        assert_eq!(
            parse_scope("checked:imap.example.org:993"),
            Some(MailScope::CheckedBy("imap.example.org:993".into()))
        );
        assert_eq!(
            parse_scope("sso:fp"),
            Some(MailScope::SingleSignOn("fp".into()))
        );
        assert_eq!(parse_scope(""), None);
        assert_eq!(parse_scope("anything"), None);
    }

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::sync::{Notify, Semaphore};

    /// The longest a worker test waits for anything: a hang fails it.
    const BOUND: Duration = Duration::from_secs(60);

    fn item(owner: &str, id: i64) -> DueItem {
        DueItem {
            owner: OwnerId::new(owner).unwrap(),
            id,
            account: wemailit_core::AccountId(1),
            host_scope: String::new(),
        }
    }

    /// A fresh owner per test (the in-flight entries are per process).
    fn owner(test: &str, n: u32) -> String {
        format!("user:worker-test-{test}-{n}")
    }

    /// Whether `owner` is in flight (a free entry is taken and given back).
    fn in_flight(work: Work, owner: &str) -> bool {
        InFlight::take(work, &OwnerId::new(owner).unwrap()).is_none()
    }

    async fn ended(tasks: Vec<tokio::task::JoinHandle<()>>) {
        for task in tasks {
            tokio::time::timeout(BOUND, task)
                .await
                .expect("a worker task did not end")
                .expect("a worker task failed");
        }
    }

    /// Sets its flag when dropped: shows a future was ended.
    struct Dropped(Arc<AtomicBool>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn the_owner_is_given_back_after_the_item_limit() {
        let who = owner("limit", 1);
        let places = Arc::new(Semaphore::new(1));
        let stopped = Arc::new(AtomicBool::new(false));
        let tasks = start_each(
            &stopped,
            vec![item(&who, 1)],
            Work::Send,
            &places,
            Duration::from_millis(100),
            |stopped: Arc<AtomicBool>, _| async move {
                let _d = Dropped(stopped);
                tokio::time::sleep(Duration::from_secs(3600)).await;
            },
        );
        assert!(in_flight(Work::Send, &who));
        ended(tasks).await;
        assert!(stopped.load(Ordering::SeqCst), "the slow item was ended");
        assert!(!in_flight(Work::Send, &who), "the owner was given back");
        assert_eq!(places.available_permits(), 1, "the place was given back");
    }

    /// Re-review W3: a panic stays in the item's task (logged there) and the
    /// owner and place are given back.
    #[tokio::test]
    async fn a_panic_is_caught_and_the_owner_given_back() {
        let who = owner("panic", 1);
        let places = Arc::new(Semaphore::new(1));
        let tasks = start_each(
            &(),
            vec![item(&who, 2)],
            Work::Wake,
            &places,
            BOUND,
            |(), _| async move { panic!("a test panic") },
        );
        ended(tasks).await;
        assert!(!in_flight(Work::Wake, &who));
        assert_eq!(places.available_permits(), 1);
    }

    #[tokio::test]
    async fn an_ended_task_ends_its_item_and_gives_the_owner_back() {
        let who = owner("abort", 1);
        let places = Arc::new(Semaphore::new(1));
        let stopped = Arc::new(AtomicBool::new(false));
        let started = Arc::new(Notify::new());
        let tasks = start_each(
            &(stopped.clone(), started.clone()),
            vec![item(&who, 3)],
            Work::Replies,
            &places,
            BOUND,
            |(stopped, started): (Arc<AtomicBool>, Arc<Notify>), _| async move {
                let _d = Dropped(stopped);
                started.notify_one();
                tokio::time::sleep(Duration::from_secs(3600)).await;
            },
        );
        tokio::time::timeout(BOUND, started.notified())
            .await
            .expect("the item started");
        for task in tasks {
            task.abort();
            let ended = tokio::time::timeout(BOUND, task).await.expect("ended");
            assert!(ended.is_err_and(|e| e.is_cancelled()));
        }
        tokio::time::timeout(BOUND, async {
            while !stopped.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the item's task was ended with it");
        assert!(!in_flight(Work::Replies, &who));
        assert_eq!(places.available_permits(), 1);
    }

    /// Re-review W1: with no free place an owner waits in turn and keeps its
    /// turn, even for longer than the item limit; nobody is skipped.
    ///
    /// On tokio's paused clock: with real time a busy computer could hold up
    /// one 80 ms item past its 150 ms limit, which rightly ended it.
    #[tokio::test(start_paused = true)]
    async fn owners_wait_in_turn_for_a_place_and_keep_their_turn() {
        let places = Arc::new(Semaphore::new(1));
        let order = Arc::new(Mutex::new(Vec::new()));
        let owners: Vec<String> = (1..=4).map(|n| owner("turn", n)).collect();
        let items = owners.iter().zip(10..).map(|(o, id)| item(o, id)).collect();
        let tasks = start_each(
            &order,
            items,
            Work::Send,
            &places,
            // Each item ends well within it; the fourth owner waits about
            // 3 x 80 ms for its place, longer than the limit.
            Duration::from_millis(150),
            |order: Arc<Mutex<Vec<i64>>>, item| async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                order.lock().unwrap().push(item.id);
            },
        );
        assert_eq!(tasks.len(), 4);
        ended(tasks).await;
        let done = order.lock().unwrap().clone();
        assert_eq!(done, vec![10, 11, 12, 13], "every owner served, in turn");
        for o in &owners {
            assert!(!in_flight(Work::Send, o));
        }
    }

    /// One item per owner per round, and none for an owner in flight.
    #[tokio::test]
    async fn one_item_per_owner_and_none_for_one_in_flight() {
        let (a, b) = (owner("once", 1), owner("once", 2));
        let places = Arc::new(Semaphore::new(4));
        let gate = Arc::new(Notify::new());
        let first = start_each(
            &gate,
            vec![item(&a, 20), item(&a, 21)],
            Work::Wake,
            &places,
            BOUND,
            |gate: Arc<Notify>, _| async move { gate.notified().await },
        );
        assert_eq!(first.len(), 1, "one item of the owner per round");
        let second = start_each(
            &gate,
            vec![item(&a, 21), item(&b, 22)],
            Work::Wake,
            &places,
            BOUND,
            |_gate: Arc<Notify>, _| async move {},
        );
        assert_eq!(second.len(), 1, "the owner in flight is skipped");
        ended(second).await;
        gate.notify_one();
        ended(first).await;
        assert!(!in_flight(Work::Wake, &a));
    }
}
