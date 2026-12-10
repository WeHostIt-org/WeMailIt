//! Send Later and Snooze while people are signed out
//! (design/mockups/send-later-snooze.html D8, D12, D24, D31, D32).
//!
//! Every [`TICK`] (30 seconds) the worker ([`run_once`]):
//!
//! 1. Ends the claims of sends left by a stopped worker
//!    ([`wemailit_core::OwnerHandle::release_stale_send`]): waiting again
//!    only when the message was never handed to the mail server, otherwise
//!    May Have Been Sent (never sent again by itself).
//! 2. Takes the scheduled messages that are due. For each, **before
//!    anything is sent**, it checks ([`check_send`]):
//!    - the administrator's switch Send And Wake Mail While People Are
//!      Signed Out is on (D31), else Paused By Your Administrator;
//!    - the person exists and is not blocked (`users.disabled`), the mailbox
//!      is still linked (not unlinked), and its account is still in the
//!      reach the session had when it was scheduled (the same IMAP server
//!      for a Mailbox Login or single sign-on session; for single sign-on
//!      the Mail Server is still that server), else Held (D32);
//!    - a mailbox password is saved, else No Password (D8);
//!    - the person's sending limits have room (D14), else Limits.
//!
//!    A held message is **Not Sent** and never sent by itself: the person
//!    decides (Send Now, Change Time, Keep As Draft) once signed in again.
//!    An allowed one is sent through the person's own mail access, restricted
//!    exactly as their session was ([`MailAccess`]), by
//!    [`wemailit_core::OwnerHandle::run_scheduled_send`], which claims it in
//!    one conditional write first (two workers, or a restart, never both
//!    send it) and sends only the exact scheduled copy.
//! 3. Wakes the snoozed mail that is due (D24), under the same checks (a
//!    snooze of a blocked person or an unlinked mailbox waits), and every
//!    [`REPLY_EVERY`] ticks brings back early the snoozes that got a new
//!    reply (D25).
//!
//! The audit log records each scheduled message sent or held
//! (`mail.send_later_sent`, `mail.send_later_held`; actor `send-later`) with
//! the account and item ids only: never a subject, recipient, password or
//! token.

use std::time::Duration;

use wemailit_core::later::{HostCheck, ScheduleProblem, ScheduledRun};
use wemailit_core::{AccountId, DueItem, OwnerId};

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

/// The scope an item was made under, from what [`MailAccess::host_scope`]
/// kept.
fn parse_scope(kept: &str) -> Option<MailScope> {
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
    Act(Box<MailAccess>),
}

/// The checks before an item of `item.owner` is sent or woken while the
/// person is away (see the module docs).
async fn check_item(state: &AppState, item: &DueItem, on: bool) -> anyhow::Result<Checked> {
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
    let (hidden, versions, server) = {
        let owner = owner_text.clone();
        state
            .db()
            .call(move |c| {
                Ok((
                    store::links::hidden_accounts(c, &owner)?,
                    store::mail_secret_versions(c, &owner)?,
                    store::mail_server(c)?,
                ))
            })
            .await?
    };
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
    let now = state.clock().now();
    let mail = MailAccess::new(state, &person, &scope, &hidden, versions, now, None, None)?;
    Ok(Checked::Act(Box::new(mail)))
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

/// One due scheduled message: checked, then held or sent.
async fn send_one(state: &AppState, item: &DueItem, on: bool) {
    let checked = match check_item(state, item, on).await {
        Ok(c) => c,
        Err(err) => {
            // Not decided now: tried at the next tick (nothing claimed).
            tracing::warn!(error = %err, item = item.id, "send later: cannot check an item");
            return;
        }
    };
    let person = person_of(state, &item.owner)
        .await
        .ok()
        .flatten()
        .map(|p| p.id);
    match checked {
        Checked::Hold(problem) => {
            let handle = state.engine().for_owner(item.owner.clone());
            match handle
                .run_scheduled_send(item.id, HostCheck::Hold(problem))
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
        Checked::Act(mail) => {
            if mail.check_send_budget(1).is_err() {
                let handle = state.engine().for_owner(item.owner.clone());
                let _ = handle
                    .run_scheduled_send(item.id, HostCheck::Hold(ScheduleProblem::Limits))
                    .await;
                audit(state, person, "mail.send_later_held", item).await;
                return;
            }
            match mail
                .mail()
                .run_scheduled_send(item.id, HostCheck::Allowed)
                .await
            {
                Ok(ScheduledRun::Sent { .. }) => {
                    mail.count_send(1);
                    audit(state, person, "mail.send_later_sent", item).await;
                }
                Ok(ScheduledRun::NotSent { item: after }) => {
                    tracing::info!(
                        item = item.id,
                        state = ?after.state,
                        problem = ?after.problem,
                        "send later: a scheduled message was not sent"
                    );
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
/// wait when it may not be (the switch off, the person blocked, the mailbox
/// unlinked).
async fn wake_one(state: &AppState, item: &DueItem, on: bool) {
    match check_item(state, item, on).await {
        Ok(Checked::Act(mail)) => {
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

/// One round of the worker (see the module docs). `replies`: also look for
/// new replies to snoozed mail (D25).
///
/// Public for the integration tests.
#[doc(hidden)]
pub async fn run_once(state: &AppState, replies: bool) {
    let engine = state.engine();
    // The engine's own clock (it checks each claim against the real time).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let on = match switch_on(state).await {
        Ok(on) => on,
        Err(err) => {
            tracing::warn!(error = %err, "send later: cannot read the administrator's switch");
            return;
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
    match engine.due_scheduled(now, PER_TICK).await {
        Ok(due) => {
            for item in &due {
                send_one(state, item, on).await;
            }
        }
        Err(err) => tracing::warn!(error = %err, "send later: cannot list due messages"),
    }
    if !on {
        return;
    }
    match engine.due_snoozes(now, PER_TICK).await {
        Ok(due) => {
            for item in &due {
                wake_one(state, item, on).await;
            }
        }
        Err(err) => tracing::warn!(error = %err, "snooze: cannot list due snoozes"),
    }
    if replies {
        match engine.open_snoozes(PER_TICK * 4).await {
            Ok(open) => {
                let mut seen: Vec<(OwnerId, AccountId)> = Vec::new();
                for item in open {
                    if seen.iter().any(|(o, _)| *o == item.owner) {
                        continue;
                    }
                    seen.push((item.owner.clone(), item.account));
                    if let Ok(Checked::Act(mail)) = check_item(state, &item, on).await {
                        if let Err(err) = mail.mail().wake_for_replies().await {
                            tracing::info!(
                                code = err.code.as_str(),
                                "snooze: new replies not checked now"
                            );
                        }
                    }
                }
            }
            Err(err) => tracing::warn!(error = %err, "snooze: cannot list snoozes"),
        }
    }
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
            run_once(&state, n.is_multiple_of(REPLY_EVERY)).await;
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
}
