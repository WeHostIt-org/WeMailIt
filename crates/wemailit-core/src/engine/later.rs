//! Send Later and Snooze (design/mockups/send-later-snooze.html; the rules
//! are in [`crate::later`]). Every operation is the owner's: an item of
//! another owner, or of an account this scope does not see, reads like a
//! missing one.
//!
//! **Sending at most once** (`run_scheduled_send`, `send_scheduled_now`):
//! the item is claimed in the store first (`Store::later_claim`, one
//! conditional write), then the exact scheduled copy is read back from
//! Drafts and checked (draft id and revision: a copy changed elsewhere is
//! never sent, D11), then sent through [`Scope::send_message`] with the
//! item's own idempotency key ([`crate::later::schedule_key`]), whose record
//! is written before the message is handed to the SMTP server. The outcome
//! is written only by the claim's holder. A claim left by a stopped sender
//! is ended by [`Scope::release_stale_send`]: back to waiting only when the
//! key was never recorded (nothing was handed over), else May Have Been
//! Sent.
//!
//! The send continues the saved draft (`saved_copy`), so the draft leaves
//! Drafts only after its Sent copy is saved, as for every send.

use super::{check_folder_list, contacts::unix_now, timed_out, Scope};
use crate::compose::pictures::KeptPicture;
use crate::compose::{Draft, DraftLink};
use crate::engine::drafts::{DraftSaved, OpenedDraft};
use crate::error::{Error, Result};
use crate::imap::conn::TaggedStatus;
use crate::later::{
    check_time, check_wake_time, clean_zone, next_try, schedule_key, HostCheck, ScheduleProblem,
    ScheduleState, ScheduledRun, ScheduledSend, SendBudget, SendChecks, SnoozeReport, SnoozeState,
    SnoozedFolderChoice, SnoozedItem, WakeReason, WakeReport, SEND_LIMIT_SECS,
    SNOOZED_FOLDER_FIELD, SNOOZED_FOLDER_NAME, SNOOZE_FOLDER_FIELD, TIME_FIELD,
};
use crate::model::{
    AccountId, ActionOutcome, ActionSelection, FlagChange, Folder, FolderId, FolderRole, MessageId,
    MoveTarget,
};
use crate::store::later::{
    DueItem, LaterRefusal, ScheduleRow, ScheduleWrite, SnoozeRow, SnoozeWrite,
};
use crate::tags::{Keyword, KeywordChange};
use crate::IdempotencyKey;

/// The latest a first try goes out by itself: one hour after its time
/// (D9). Later, the person is asked (Not Sent, `late`).
pub const LATE_FIRST_TRY_SECS: i64 = 60 * 60;

/// When a wake that could not move the mail back is tried again.
const WAKE_RETRY_SECS: i64 = 15 * 60;

/// The most snoozes looked at for new replies in one call (D25).
const REPLY_CHECKS: usize = 50;

/// What [`Scope::schedule_send`] did: the saved draft and its item.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScheduledSaved {
    /// The draft as saved in Drafts (with its time).
    pub saved: DraftSaved,
    /// The item.
    pub item: ScheduledSend,
}

/// The account's Snoozed folder (D19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SnoozedFolder {
    /// The folder made or chosen for Snooze, when there is one.
    pub folder: Option<FolderId>,
    /// A folder named "Snoozed" that is there already, to offer.
    pub suggested: Option<FolderId>,
}

fn not_found(what: &'static str, id: i64) -> Error {
    Error::NotFound { what, id }
}

fn scheduled_not_found(id: i64) -> Error {
    not_found("scheduled message", id)
}

fn snooze_not_found(id: i64) -> Error {
    not_found("snoozed conversation", id)
}

fn refusal(r: LaterRefusal, missing: Error) -> Error {
    match r {
        LaterRefusal::NotFound => missing,
        LaterRefusal::Busy => Error::Busy("it is being sent or woken right now".into()),
        LaterRefusal::TooMany => Error::TooMany(
            "At most 100 messages can wait to be sent, and 1000 conversations be snoozed.".into(),
        ),
        LaterRefusal::NeedsConfirm => Error::InvalidAction {
            field: MAY_SEND_TWICE_FIELD,
            reason: "This message may have been sent already. Sending it again may send it \
                     twice: confirm that first."
                .into(),
        },
    }
}

/// The field of the refusal "it May Have Been Sent: confirm it may go out
/// twice" (L1).
pub const MAY_SEND_TWICE_FIELD: &str = "may_send_twice";

/// How many recipients a draft goes to (To, Cc and Bcc), as the ordinary
/// send counts them against the sending limits.
fn recipient_count(draft: &Draft) -> u32 {
    u32::try_from(draft.to.len() + draft.cc.len() + draft.bcc.len()).unwrap_or(u32::MAX)
}

fn time_refused(problem: crate::later::TimeProblem) -> Error {
    Error::InvalidAction {
        field: TIME_FIELD,
        reason: problem.message().into(),
    }
}

/// Snooze is not offered in Drafts, Sent, Trash, Junk (D23), nor in the
/// folders that only show mail kept elsewhere.
fn snooze_offered(role: Option<FolderRole>) -> bool {
    !matches!(
        role,
        Some(
            FolderRole::Drafts
                | FolderRole::Sent
                | FolderRole::Trash
                | FolderRole::Junk
                | FolderRole::All
                | FolderRole::Flagged
        )
    )
}

/// Whether a folder may be chosen as the Snoozed folder.
fn may_be_snoozed_folder(folder: &Folder) -> bool {
    folder.selectable && matches!(folder.role, None | Some(FolderRole::Archive))
}

/// The longest one scheduled send may take ([`SEND_LIMIT_SECS`]; shorter in
/// a test that sets `SEND_LIMIT_FOR_TESTS` on its thread).
fn send_limit() -> std::time::Duration {
    #[cfg(test)]
    if let Some(limit) = crate::later::SEND_LIMIT_FOR_TESTS.with(std::cell::Cell::get) {
        return limit;
    }
    std::time::Duration::from_secs(SEND_LIMIT_SECS)
}

/// How many times a scheduled send waits for a sync of its account already
/// running, [`SYNC_BUSY_WAIT`] each time.
const SYNC_BUSY_TRIES: u32 = 20;

/// The wait between those tries.
const SYNC_BUSY_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// What a failed send means for the item: the problem, and whether it is
/// worth trying again by itself (D12).
fn classify(err: &Error) -> (ScheduleProblem, bool) {
    use ScheduleProblem as P;
    let err = match err {
        Error::Connect { source, .. } => source.as_ref(),
        other => other,
    };
    match err {
        Error::AuthenticationFailed(_) | Error::CredentialsRefused(_) => {
            (P::PasswordRefused, false)
        }
        Error::MissingSecret(_) => (P::NoPassword, false),
        Error::RecipientsRejected(_) => (P::RecipientsRefused, false),
        Error::NotFound { .. } => (P::DraftGone, false),
        Error::MessageTooLarge { .. }
        | Error::InvalidDraft { .. }
        | Error::BodyTooLarge { .. }
        | Error::AttachmentTooLarge { .. }
        | Error::TooMany(_)
        | Error::Unsupported(_)
        | Error::KeptFilesRefused { .. }
        | Error::PictureRefused { .. }
        | Error::ForwardRefused(_) => (P::Limits, false),
        Error::SmtpRejected { code, .. } => (P::Unavailable, (400..500).contains(code)),
        Error::Connect { .. }
        | Error::Io { .. }
        | Error::Tls(_)
        | Error::TlsSetup { .. }
        | Error::Timeout(_)
        | Error::Protocol(_)
        | Error::SmtpProtocol(_)
        | Error::AuthUnavailable(_)
        | Error::CommandFailed { .. }
        | Error::Busy(_) => (P::Unavailable, true),
        _ => (P::Unavailable, false),
    }
}

/// The draft to send from the scheduled copy `opened`: its recipients and
/// text, continuing the copy (its files kept from it: the pictures its text
/// shows as they were saved, the rest as attachments).
fn draft_from_copy(opened: &OpenedDraft, draft_id: &str) -> Draft {
    let html = opened.html.clone();
    let mut kept_attachments = Vec::new();
    let mut kept_pictures = Vec::new();
    for a in &opened.attachments {
        let shown = match (&html, a.inline, a.content_id.as_deref()) {
            (Some(h), true, Some(cid)) if !cid.is_empty() => h.contains(&format!("cid:{cid}")),
            _ => false,
        };
        if shown {
            kept_pictures.push(KeptPicture {
                index: a.index,
                // As saved: details were removed then, unless kept.
                keep_details: true,
            });
        } else {
            kept_attachments.push(a.index);
        }
    }
    let link = opened.link.as_ref().and_then(|l| {
        l.message.map(|m| match l.kind {
            crate::engine::drafts::OpenedLinkKind::Reply => DraftLink::Reply(m),
            crate::engine::drafts::OpenedLinkKind::Forward => DraftLink::Forward(m),
        })
    });
    Draft {
        from: opened.from.clone(),
        to: opened.to.clone(),
        cc: opened.cc.clone(),
        bcc: opened.bcc.clone(),
        subject: opened.subject.clone(),
        text: opened.text.clone(),
        html,
        link,
        saved_copy: Some(opened.message),
        saved_draft_id: Some(draft_id.to_owned()),
        kept_attachments,
        kept_pictures,
        ..Draft::default()
    }
}

/// The key of a send the person asked for again after May Have Been Sent:
/// a new one (the earlier key's outcome is unknown and is never reused).
fn again_key(row: &ScheduleRow, attempt: u32) -> String {
    format!(
        "{}:again{attempt}",
        schedule_key(row.id, &row.draft_id, row.revision)
    )
}

/// For the host's worker: what is due across owners. Each item is then
/// handled through its owner's handle, where every check is made again.
impl super::Engine {
    /// Scheduled messages of every owner due at `now` (at most `limit`).
    /// Paused ones more than two hours past their time become Not Sent
    /// first (D6).
    ///
    /// # Errors
    ///
    /// [`crate::Error::Store`] if the store fails.
    pub async fn due_scheduled(&self, now: i64, limit: usize) -> Result<Vec<DueItem>> {
        self.db()
            .call(move |s| s.later_expire_paused(now, crate::later::LATEST_SECS))
            .await?;
        self.db().read(move |s| s.later_due(now, limit)).await
    }

    /// Scheduled messages of every owner claimed by a sender that stopped
    /// (see [`crate::OwnerHandle::release_stale_send`]).
    ///
    /// # Errors
    ///
    /// [`crate::Error::Store`] if the store fails.
    pub async fn stale_scheduled(&self, now: i64) -> Result<Vec<DueItem>> {
        self.db().read(move |s| s.later_stale(now)).await
    }

    /// Snoozes of every owner whose time came at `now` (at most `limit`);
    /// wakes left half-done by a stopped waker are snoozed again first.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Store`] if the store fails.
    pub async fn due_snoozes(&self, now: i64, limit: usize) -> Result<Vec<DueItem>> {
        self.db().call(move |s| s.snooze_release_stale(now)).await?;
        self.db().read(move |s| s.snooze_due(now, limit)).await
    }

    /// One snoozed item of each owner with snoozed mail, owners after
    /// `after` in order, at most `limit` (for the new-reply check: the host
    /// pages through every owner, starting again at `""` once a page comes
    /// back short).
    ///
    /// # Errors
    ///
    /// [`crate::Error::Store`] if the store fails.
    pub async fn snooze_owners(&self, after: String, limit: usize) -> Result<Vec<DueItem>> {
        self.db()
            .read(move |s| s.snooze_owners(&after, limit))
            .await
    }
}

impl Scope {
    // ---------------------------------------------------------- Send Later

    /// The scheduled item `id`, when it is this owner's and its account is
    /// one this scope sees.
    async fn visible_schedule(&self, id: i64) -> Result<ScheduleRow> {
        let owner = self.owner.clone();
        let row = self
            .db()
            .read(move |s| s.later_item(&owner, id))
            .await?
            .ok_or_else(|| scheduled_not_found(id))?;
        self.check_visible(row.account, scheduled_not_found(id))
            .await?;
        Ok(row)
    }

    /// Refuses an ordinary send, save or move of draft `draft_id` or of
    /// `messages` while a scheduled send of it is being sent (re-review E4):
    /// it is never sent a second time by hand in those seconds.
    pub(crate) async fn refuse_while_scheduled_sending(
        &self,
        draft_id: Option<String>,
        messages: Vec<i64>,
    ) -> Result<()> {
        if draft_id.is_none() && messages.is_empty() {
            return Ok(());
        }
        let owner = self.owner.clone();
        let sending = self
            .db()
            .read(move |s| s.later_sending_for(&owner, draft_id.as_deref(), &messages))
            .await?;
        if sending {
            return Err(Error::ScheduledSending);
        }
        Ok(())
    }

    async fn schedule_view(&self, row: ScheduleRow) -> Result<ScheduledSend> {
        self.db().read(move |s| s.later_view(row)).await
    }

    /// Saves `draft` in Drafts with its time and schedules it (D4). One
    /// item per draft: scheduling a draft again (Keep Schedule after an
    /// edit, D6) changes its item.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn schedule_send(
        &self,
        account: AccountId,
        draft_id: Option<String>,
        draft: Draft,
        send_at: i64,
        time_zone: String,
        host_scope: String,
        may_send_twice: bool,
    ) -> Result<ScheduledSaved> {
        let now = unix_now();
        check_time(send_at, now).map_err(time_refused)?;
        if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
            return Err(Error::InvalidDraft {
                field: "to",
                reason: "add at least one recipient".into(),
            });
        }
        self.account(account).await?;
        // The limit and the May Have Been Sent confirmation, before anything
        // is saved (both checked again when written).
        let owner = self.owner.clone();
        let (listed, mine) = {
            let id = draft_id.clone();
            self.db()
                .read(move |s| {
                    let list = s.later_list(&owner)?;
                    let listed = list.iter().filter(|i| i.state.counts()).count();
                    let mine = id.and_then(|d| {
                        list.iter()
                            .find(|i| i.draft_id == d && i.state.counts())
                            .map(|i| i.state)
                    });
                    Ok((listed, mine))
                })
                .await?
        };
        if listed >= crate::later::MAX_WAITING && mine.is_none() {
            return Err(refusal(LaterRefusal::TooMany, scheduled_not_found(0)));
        }
        if mine == Some(ScheduleState::MaybeSent) && !may_send_twice {
            return Err(refusal(LaterRefusal::NeedsConfirm, scheduled_not_found(0)));
        }
        let saved = self
            .save_draft_at(account, draft_id, draft, true, Some(send_at))
            .await?;
        let w = ScheduleWrite {
            account,
            message: saved.message_id,
            draft_id: saved.draft_id.clone(),
            revision: saved.revision,
            send_at,
            time_zone: clean_zone(&time_zone),
            host_scope,
        };
        let owner = self.owner.clone();
        let row = self
            .db()
            .call(move |s| s.later_schedule(&owner, &w, may_send_twice, now))
            .await?
            .map_err(|r| refusal(r, scheduled_not_found(0)))?;
        let item = self.schedule_view(row).await?;
        Ok(ScheduledSaved { saved, item })
    }

    /// The owner's scheduled messages of the accounts this scope sees:
    /// waiting, paused, being sent and Not Sent (D5).
    pub(crate) async fn scheduled_sends(&self) -> Result<Vec<ScheduledSend>> {
        let seen: Vec<AccountId> = self.accounts().await?.iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let list = self.db().read(move |s| s.later_list(&owner)).await?;
        Ok(list
            .into_iter()
            .filter(|i| seen.contains(&i.account_id))
            .collect())
    }

    /// Pauses item `id` while it is edited (D6): never sent while paused.
    pub(crate) async fn pause_scheduled(&self, id: i64) -> Result<ScheduledSend> {
        self.visible_schedule(id).await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let row = self
            .db()
            .call(move |s| {
                s.later_mark(
                    &owner,
                    id,
                    &[
                        ScheduleState::Waiting,
                        ScheduleState::Paused,
                        ScheduleState::NotSent,
                        ScheduleState::Held,
                    ],
                    ScheduleState::Paused,
                    None,
                    now,
                )
            })
            .await?
            .map_err(|r| refusal(r, scheduled_not_found(id)))?;
        self.schedule_view(row).await
    }

    /// Saves the scheduled copy of `row` again, with `send_at` as its time
    /// (or none: an ordinary draft again).
    async fn resave(&self, row: &ScheduleRow, send_at: Option<i64>) -> Result<DraftSaved> {
        let opened = self.open_draft(row.message).await?;
        if opened.draft_id.as_deref() != Some(row.draft_id.as_str()) {
            return Err(scheduled_not_found(row.id));
        }
        let draft = draft_from_copy(&opened, &row.draft_id);
        self.save_draft_at(
            row.account,
            Some(row.draft_id.clone()),
            draft,
            true,
            send_at,
        )
        .await
    }

    /// Change Time (D29) for item `id`, or puts an item kept as a draft back
    /// on the schedule (Undo, D7). The item is paused first (L7: no sender
    /// can take it at the old time while its copy is saved again), then the
    /// copy in Drafts is saved again with the new time; when that save
    /// fails the item is put back as it was.
    pub(crate) async fn reschedule_send(
        &self,
        id: i64,
        send_at: i64,
        time_zone: String,
        host_scope: String,
        may_send_twice: bool,
    ) -> Result<ScheduledSend> {
        let now = unix_now();
        // Not yours or not there: 404 before anything about the time.
        self.visible_schedule(id).await?;
        check_time(send_at, now).map_err(time_refused)?;
        let owner = self.owner.clone();
        let row = self
            .db()
            .call(move |s| s.later_pause_for_change(&owner, id, may_send_twice, now))
            .await?
            .map_err(|r| refusal(r, scheduled_not_found(id)))?;
        let saved = match self.resave(&row, Some(send_at)).await {
            Ok(saved) => saved,
            Err(err) => {
                let owner = self.owner.clone();
                let before = row.clone();
                self.db()
                    .call(move |s| s.later_unpause(&owner, &before, unix_now()))
                    .await?;
                return Err(err);
            }
        };
        let w = ScheduleWrite {
            account: row.account,
            message: saved.message_id,
            draft_id: saved.draft_id,
            revision: saved.revision,
            send_at,
            time_zone: clean_zone(&time_zone),
            host_scope,
        };
        let owner = self.owner.clone();
        let row = self
            .db()
            .call(move |s| s.later_reschedule(&owner, id, &w, now))
            .await?
            .map_err(|r| refusal(r, scheduled_not_found(id)))?;
        self.schedule_view(row).await
    }

    /// Keep As Draft (D7): takes item `id` off the schedule at once (so it
    /// is never sent), then saves its copy again without the time (a mark
    /// only: when that save fails the draft keeps the old mark, and nothing
    /// sends it).
    pub(crate) async fn keep_scheduled_as_draft(&self, id: i64) -> Result<ScheduledSend> {
        self.visible_schedule(id).await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let row = self
            .db()
            .call(move |s| {
                s.later_mark(
                    &owner,
                    id,
                    &[
                        ScheduleState::Waiting,
                        ScheduleState::Paused,
                        ScheduleState::NotSent,
                        ScheduleState::MaybeSent,
                        ScheduleState::Held,
                    ],
                    ScheduleState::Kept,
                    None,
                    now,
                )
            })
            .await?
            .map_err(|r| refusal(r, scheduled_not_found(id)))?;
        let row = match self.resave(&row, None).await {
            // The item names the new copy, so a later Undo finds it.
            Ok(saved) => {
                let owner = self.owner.clone();
                let (message, revision) = (saved.message_id, saved.revision);
                self.db()
                    .call(move |s| s.later_set_copy(&owner, id, message, revision, now))
                    .await?
                    .unwrap_or(row)
            }
            Err(err) => {
                tracing::info!(
                    owner = %self.owner,
                    item = id,
                    error = %err,
                    "a draft kept from the schedule still has its time mark"
                );
                row
            }
        };
        self.schedule_view(row).await
    }

    /// Send Now (D18): sends item `id` at once, whatever its time; also a
    /// Not Sent or held one, and one that May Have Been Sent only when the
    /// person confirmed it may go out twice (`may_send_twice`, with a new
    /// key). Never one being sent.
    pub(crate) async fn send_scheduled_now(
        &self,
        id: i64,
        may_send_twice: bool,
        budget: Option<SendBudget>,
    ) -> Result<ScheduledRun> {
        let before = self.visible_schedule(id).await?;
        match before.state {
            ScheduleState::Sending => {
                return Err(refusal(LaterRefusal::Busy, scheduled_not_found(id)));
            }
            // Sent, or kept as a draft: nothing to send here.
            ScheduleState::Sent | ScheduleState::Kept => return Err(scheduled_not_found(id)),
            ScheduleState::MaybeSent if !may_send_twice => {
                return Err(refusal(LaterRefusal::NeedsConfirm, scheduled_not_found(id)));
            }
            _ => {}
        }
        let mut from = vec![
            ScheduleState::Waiting,
            ScheduleState::Paused,
            ScheduleState::NotSent,
            ScheduleState::Held,
        ];
        if may_send_twice {
            from.push(ScheduleState::MaybeSent);
        }
        let owner = self.owner.clone();
        let now = unix_now();
        let claimed = self
            .db()
            .call(move |s| s.later_claim(&owner, id, &from, None, now))
            .await?;
        let Some(row) = claimed else {
            return Err(refusal(LaterRefusal::Busy, scheduled_not_found(id)));
        };
        let key = if before.state == ScheduleState::MaybeSent {
            again_key(&row, row.attempts)
        } else {
            schedule_key(row.id, &row.draft_id, row.revision)
        };
        self.send_claimed(row, key, true, budget.map(SendChecks::budget))
            .await
    }

    /// Holds For Your Check every waiting or paused item of the owner (M5).
    pub(crate) async fn hold_scheduled_for_check(&self) -> Result<usize> {
        let owner = self.owner.clone();
        let now = unix_now();
        let n = self
            .db()
            .call(move |s| s.later_hold_all(&owner, now))
            .await?;
        if n > 0 {
            tracing::info!(owner = %self.owner, held = n, "scheduled messages held for a check");
        }
        Ok(n)
    }

    /// Resume All (M5): the owner's held items of the accounts this scope
    /// sees go back on the schedule, kept with `host_scope`.
    pub(crate) async fn resume_held_scheduled(
        &self,
        host_scope: String,
    ) -> Result<Vec<ScheduledSend>> {
        let seen: Vec<AccountId> = self.accounts().await?.iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let now = unix_now();
        let ids = self
            .db()
            .call(move |s| s.later_resume_held(&owner, &seen, &host_scope, now))
            .await?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let owner = self.owner.clone();
            if let Some(row) = self.db().read(move |s| s.later_item(&owner, id)).await? {
                out.push(self.schedule_view(row).await?);
            }
        }
        Ok(out)
    }

    /// Sends item `id` if it is due (the host's worker, D8 and D9): claimed
    /// first; held (never sent) when the host's checks say so; Not Sent
    /// (asked about) when the first try would be more than an hour late.
    pub(crate) async fn run_scheduled_send(
        &self,
        id: i64,
        check: HostCheck,
        checks: Option<SendChecks>,
    ) -> Result<ScheduledRun> {
        let owner = self.owner.clone();
        let now = unix_now();
        let claimed = self
            .db()
            .call(move |s| s.later_claim(&owner, id, &[ScheduleState::Waiting], Some(now), now))
            .await?;
        let Some(row) = claimed else {
            return Ok(ScheduledRun::NotDue);
        };
        let claim = row.claim.clone().unwrap_or_default();
        let hold = match check {
            HostCheck::Hold(problem) => Some(problem),
            HostCheck::Allowed => {
                let visible = self
                    .check_visible(row.account, scheduled_not_found(id))
                    .await
                    .is_ok();
                if !visible {
                    Some(ScheduleProblem::Held)
                } else if (row.attempts <= 1 && now > row.send_at + LATE_FIRST_TRY_SECS)
                    || crate::later::too_late(row.send_at, now)
                {
                    Some(ScheduleProblem::Late)
                } else {
                    None
                }
            }
        };
        if let Some(problem) = hold {
            // A hold is not a try.
            let state = HostCheck::held_state(problem);
            return self
                .finish_send(&row, &claim, state, Some(problem), None)
                .await
                .map(|item| ScheduledRun::NotSent { item });
        }
        let key = schedule_key(row.id, &row.draft_id, row.revision);
        self.send_claimed(row, key, false, checks).await
    }

    /// Writes the outcome of the claimed send `row` and returns the item.
    async fn finish_send(
        &self,
        row: &ScheduleRow,
        claim: &str,
        state: ScheduleState,
        problem: Option<ScheduleProblem>,
        next: Option<i64>,
    ) -> Result<ScheduledSend> {
        self.finish_send_with(row, claim, state, problem, next, Vec::new())
            .await
    }

    async fn finish_send_with(
        &self,
        row: &ScheduleRow,
        claim: &str,
        state: ScheduleState,
        problem: Option<ScheduleProblem>,
        next: Option<i64>,
        refused: Vec<String>,
    ) -> Result<ScheduledSend> {
        let owner = self.owner.clone();
        let (id, claim) = (row.id, claim.to_owned());
        let now = unix_now();
        let sent_at = (state == ScheduleState::Sent).then_some(now);
        let held = self
            .db()
            .call(move |s| {
                s.later_finish(
                    &owner, id, &claim, state, problem, next, sent_at, &refused, now,
                )
            })
            .await?;
        if !held {
            tracing::warn!(
                owner = %self.owner,
                item = id,
                "a scheduled send's claim was taken back before its outcome was written"
            );
        }
        let owner = self.owner.clone();
        let row = self
            .db()
            .read(move |s| s.later_item(&owner, id))
            .await?
            .ok_or_else(|| scheduled_not_found(id))?;
        self.schedule_view(row).await
    }

    /// Sends the claimed item `row` with `key` and writes the outcome.
    async fn send_claimed(
        &self,
        row: ScheduleRow,
        key: String,
        by_hand: bool,
        checks: Option<SendChecks>,
    ) -> Result<ScheduledRun> {
        let claim = row.claim.clone().unwrap_or_default();
        let fail = |problem: ScheduleProblem, retry: bool| {
            let now = unix_now();
            let next = (retry && !by_hand)
                .then(|| next_try(row.send_at, row.attempts, now))
                .flatten();
            match next {
                Some(at) => (ScheduleState::Waiting, Some(problem), Some(at)),
                None => (ScheduleState::NotSent, Some(problem), None),
            }
        };
        let limit = send_limit();
        // Too slow (L3): ended here, before its claim could be thought
        // stale. May Have Been Sent once the message may have been handed
        // over, else tried again as any temporary failure.
        let result = if let Ok(result) =
            tokio::time::timeout(limit, self.send_copy(&row, &key, checks)).await
        {
            result
        } else {
            let owner = self.owner.clone();
            let id = row.id;
            let handed = self
                .db()
                .read(move |s| s.later_item(&owner, id))
                .await?
                .is_some_and(|r| r.handed_at.is_some());
            if handed {
                Err(Error::SendOutcomeUnknown(
                    "the scheduled send took too long".into(),
                ))
            } else {
                Err(Error::Timeout("the scheduled send took too long"))
            }
        };
        let mut recipients = 0;
        let (state, problem, next, refused) = match result {
            Ok(Ok((outcome, count))) => {
                recipients = count;
                let refused: Vec<String> = outcome
                    .report
                    .rejected
                    .iter()
                    .map(|r| r.address.clone())
                    .collect();
                let problem = (!refused.is_empty()).then_some(ScheduleProblem::SomeRefused);
                (ScheduleState::Sent, problem, None, refused)
            }
            // Held For Your Check at the last moment (N1): never sent by itself.
            Ok(Err((ScheduleProblem::CredentialsChanged, _))) => (
                ScheduleState::Held,
                Some(ScheduleProblem::CredentialsChanged),
                None,
                Vec::new(),
            ),
            Ok(Err((problem, retry))) => {
                let (s, p, n) = if retry {
                    fail(problem, true)
                } else {
                    (ScheduleState::NotSent, Some(problem), None)
                };
                (s, p, n, Vec::new())
            }
            Err(Error::SendOutcomeUnknown(_)) => (ScheduleState::MaybeSent, None, None, Vec::new()),
            Err(err) => {
                let (problem, retry) = classify(&err);
                let (s, p, n) = fail(problem, retry);
                tracing::info!(
                    owner = %self.owner,
                    item = row.id,
                    error = %err,
                    "a scheduled message was not sent"
                );
                (s, p, n, Vec::new())
            }
        };
        let item = self
            .finish_send_with(&row, &claim, state, problem, next, refused)
            .await?;
        Ok(if state == ScheduleState::Sent {
            ScheduledRun::Sent { item, recipients }
        } else {
            ScheduledRun::NotSent { item }
        })
    }

    /// Reads the scheduled copy back and sends it, with the number of its
    /// recipients. `Ok(Err((problem, retry)))`: not sent, for a reason that
    /// is not an error of the send (the copy changed or is gone: never
    /// tried again; over the sending limits: tried again later, D14).
    async fn send_copy(
        &self,
        row: &ScheduleRow,
        key: &str,
        checks: Option<SendChecks>,
    ) -> Result<std::result::Result<(super::SendOutcome, u32), (ScheduleProblem, bool)>> {
        let key = IdempotencyKey::new(key.to_owned())
            .map_err(|_| Error::Internal("a scheduled send's key".into()))?;
        let account = self.account(row.account).await?;
        // The Drafts folder as the server has it now: a copy changed or
        // removed elsewhere is not sent (D11).
        if let Some(place) = self.find_drafts_folder(row.account).await? {
            // A sync of the account already running (for example the one
            // after the Sent copy of a send just before) is waited for, a
            // few seconds at most, rather than failing this send.
            let mut tries = 0;
            loop {
                match self.sync_folder(place.folder.id).await {
                    Err(Error::Busy(_)) if tries < SYNC_BUSY_TRIES => {
                        tries += 1;
                        tokio::time::sleep(SYNC_BUSY_WAIT).await;
                    }
                    other => {
                        other?;
                        break;
                    }
                }
            }
        } else {
            return Ok(Err((ScheduleProblem::DraftGone, false)));
        }
        let opened = match self.open_draft(row.message).await {
            Ok(o) => o,
            Err(Error::NotFound { .. }) => return Ok(Err((ScheduleProblem::DraftGone, false))),
            Err(e) => return Err(e),
        };
        if opened.draft_id.as_deref() != Some(row.draft_id.as_str())
            || opened.revision != Some(row.revision)
        {
            return Ok(Err((ScheduleProblem::ChangedElsewhere, false)));
        }
        let mut draft = draft_from_copy(&opened, &row.draft_id);
        // Only the account's own address, as for every send (L5): the copy's
        // name is kept, its address is the account's.
        if let Some(from) = draft.from.as_mut() {
            if !from.address.eq_ignore_ascii_case(&account.config.email) {
                tracing::info!(
                    owner = %self.owner,
                    item = row.id,
                    "a scheduled copy's sender was not the account's address: the account's is used"
                );
            }
            from.address.clone_from(&account.config.email);
        }
        // The person's sending limits with the exact copy (M1).
        let recipients = recipient_count(&draft);
        if let Some(checks) = &checks {
            if !(checks.budget)(recipients) {
                return Ok(Err((ScheduleProblem::Limits, true)));
            }
            // The host's last check, right before the hand-off (N1): an event
            // since the claim (a password changed, Sign Out Everywhere) holds
            // it For Your Check.
            if let Some(hand_off) = &checks.hand_off {
                if !hand_off().await {
                    return Ok(Err((ScheduleProblem::CredentialsChanged, false)));
                }
            }
        }
        // From here on the message may be handed over (L2).
        let owner = self.owner.clone();
        let (id, claim) = (row.id, row.claim.clone().unwrap_or_default());
        let held = self
            .db()
            .call(move |s| s.later_handed(&owner, id, &claim, unix_now()))
            .await?;
        if !held {
            return Err(Error::Busy("the claim was taken back".into()));
        }
        let outcome = self
            .send_message_unguarded(row.account, draft, Some(key))
            .await?;
        Ok(Ok((outcome, recipients)))
    }

    /// Ends the claim of item `id` left by a sender that stopped (the host
    /// lists them with `Engine::stale_scheduled`): waiting again when its
    /// key was never recorded (nothing was handed over), otherwise May Have
    /// Been Sent. `false`: nothing to end.
    pub(crate) async fn release_stale_send(&self, id: i64) -> Result<bool> {
        let row = self.visible_schedule(id).await?;
        if row.state != ScheduleState::Sending {
            return Ok(false);
        }
        let mut handed_over = false;
        for key in [
            schedule_key(row.id, &row.draft_id, row.revision),
            again_key(&row, row.attempts),
        ] {
            let key = IdempotencyKey::new(key)
                .map_err(|_| Error::Internal("a scheduled send's key".into()))?;
            handed_over |= self.send_key_recorded(row.account, key).await?;
        }
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.later_release_stale(&owner, id, handed_over, now))
            .await
    }

    // -------------------------------------------------------------- Snooze

    /// The account's folders with their server paths.
    async fn account_folders(&self, account: AccountId) -> Result<Vec<(Folder, String)>> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| {
                let folders = s.folders(&owner, account)?;
                let paths = s.later_folder_paths(&owner, account)?;
                Ok(folders
                    .into_iter()
                    .filter_map(|f| {
                        let path = paths.iter().find(|(id, _)| *id == f.id.0)?.1.clone();
                        Some((f, path))
                    })
                    .collect())
            })
            .await
    }

    /// The account's Snoozed folder, as stored, when it is still there.
    async fn snoozed_place(&self, account: AccountId) -> Result<Option<(Folder, String)>> {
        let owner = self.owner.clone();
        let path = self
            .db()
            .read(move |s| s.snoozed_folder_path(&owner, account))
            .await?;
        let Some(path) = path else { return Ok(None) };
        let folder = self
            .account_folders(account)
            .await?
            .into_iter()
            .find(|(f, p)| *p == path && f.selectable);
        Ok(folder)
    }

    /// The account's Snoozed folder, and one named Snoozed to offer (D19).
    pub(crate) async fn snoozed_folder(&self, account: AccountId) -> Result<SnoozedFolder> {
        self.account(account).await?;
        let folder = self.snoozed_place(account).await?.map(|(f, _)| f.id);
        let suggested = if folder.is_none() {
            self.account_folders(account)
                .await?
                .into_iter()
                .find(|(f, _)| {
                    may_be_snoozed_folder(f) && f.name.eq_ignore_ascii_case(SNOOZED_FOLDER_NAME)
                })
                .map(|(f, _)| f.id)
        } else {
            None
        };
        Ok(SnoozedFolder { folder, suggested })
    }

    /// Creates the Snoozed folder or chooses one (D19), only when asked.
    pub(crate) async fn set_snoozed_folder(
        &self,
        account: AccountId,
        choice: SnoozedFolderChoice,
    ) -> Result<SnoozedFolder> {
        self.account(account).await?;
        let path = match choice {
            SnoozedFolderChoice::Choose(id) => {
                let owner = self.owner.clone();
                let (folder, path) = self
                    .db()
                    .read(move |s| Ok((s.folder(&owner, id)?, s.folder_path(&owner, id)?)))
                    .await?;
                let (Some(folder), Some(path)) = (folder.filter(|f| f.account_id == account), path)
                else {
                    return Err(super::folder_not_found(id));
                };
                if !may_be_snoozed_folder(&folder) {
                    return Err(Error::InvalidAction {
                        field: SNOOZED_FOLDER_FIELD,
                        reason: "Snoozed mail cannot be kept in that folder.".into(),
                    });
                }
                path
            }
            SnoozedFolderChoice::Create => {
                self.run_detached(account, move |scope, access| async move {
                    let limit = scope.inner().limits.action_timeout;
                    tokio::time::timeout(limit, scope.create_snoozed_folder(&access.account))
                        .await
                        .map_err(|_| timed_out())?
                })
                .await?
            }
        };
        let owner = self.owner.clone();
        let stored = self
            .db()
            .call(move |s| s.set_snoozed_folder_path(&owner, account, &path))
            .await?;
        if !stored {
            return Err(super::account_not_found(account));
        }
        self.note_change(account);
        self.snoozed_folder(account).await
    }

    /// Makes a folder "Snoozed" on the server (below INBOX on a server that
    /// keeps every folder there) and reads the folder list again. A folder
    /// of that name already there is used when it has no special use.
    async fn create_snoozed_folder(&self, account: &crate::model::Account) -> Result<String> {
        let account_id = account.id;
        let folders = self.account_folders(account_id).await?;
        let prefix = folders.iter().find_map(|(f, _)| {
            let d = f.delimiter.clone().filter(|d| !d.is_empty())?;
            let below = format!("INBOX{d}");
            (f.role.is_some_and(|r| r != FolderRole::Inbox)
                && f.name.len() > below.len()
                && f.name[..below.len()].eq_ignore_ascii_case(&below))
            .then_some(below)
        });
        let path = format!("{}{SNOOZED_FOLDER_NAME}", prefix.unwrap_or_default());
        let mut session = self.login(account).await?;
        let done = session.create_mailbox(&path, true).await?;
        if done.status != TaggedStatus::Ok && done.code.as_deref() != Some("ALREADYEXISTS") {
            session.logout().await;
            return Err(Error::Refused(
                "The mail server did not make the Snoozed folder.".into(),
            ));
        }
        let remote = session.list().await;
        session.logout().await;
        let remote = remote?;
        check_folder_list(&remote)?;
        let Some(made) = remote.iter().find(|f| f.path == path && f.selectable) else {
            return Err(Error::Refused(
                "The mail server did not make the Snoozed folder.".into(),
            ));
        };
        if !matches!(made.role, None | Some(FolderRole::Archive)) {
            return Err(Error::Refused(
                "A folder named Snoozed is there, but the mail server uses it as another \
                 special folder."
                    .into(),
            ));
        }
        self.db()
            .call(move |s| {
                s.replace_folders(account_id, &remote)?;
                Ok(())
            })
            .await?;
        Ok(path)
    }

    /// Snoozes the selected conversations (or messages) of one folder until
    /// `wake_at` (D19 to D27): moves them to the Snoozed folder and records
    /// where they came from. Several at once (D26); tags stay (D27).
    #[allow(clippy::too_many_lines)] // One move, step by step, each step recorded.
    pub(crate) async fn snooze_messages(
        &self,
        selection: ActionSelection,
        wake_at: i64,
        time_zone: String,
        host_scope: String,
    ) -> Result<SnoozeReport> {
        let now = unix_now();
        check_wake_time(wake_at, now).map_err(time_refused)?;
        let (source, targets) = self.action_source(&selection).await?;
        let account = source.folder.account_id;
        let Some((snoozed, snoozed_path)) = self.snoozed_place(account).await? else {
            return Err(Error::InvalidAction {
                field: SNOOZED_FOLDER_FIELD,
                reason: "Create a Snoozed folder or choose one first.".into(),
            });
        };
        if !snooze_offered(source.folder.role) || source.folder.id == snoozed.id {
            return Err(Error::InvalidAction {
                field: SNOOZE_FOLDER_FIELD,
                reason: "Mail in this folder cannot be snoozed.".into(),
            });
        }
        // Each message with its Message-ID (the only name that survives a
        // move) and conversation.
        let owner = self.owner.clone();
        let ids: Vec<MessageId> = targets.iter().map(|t| t.id).collect();
        let found = self
            .db()
            .read(move |s| {
                ids.into_iter()
                    .map(|id| s.message(&owner, id).map(|m| (id, m)))
                    .collect::<Result<Vec<_>>>()
            })
            .await?;
        let mut failed = Vec::new();
        let mut groups: Vec<(crate::model::ConversationId, Vec<(MessageId, String)>)> = Vec::new();
        for (id, m) in found {
            match m.and_then(|m| m.message_id_header.clone().map(|h| (m.conversation_id, h))) {
                Some((conversation, header)) if !header.is_empty() => {
                    match groups.iter_mut().find(|(c, _)| *c == conversation) {
                        Some((_, list)) => list.push((id, header)),
                        None => groups.push((conversation, vec![(id, header)])),
                    }
                }
                _ => failed.push(id),
            }
        }
        if groups.is_empty() {
            return Ok(SnoozeReport {
                snoozed: Vec::new(),
                failed,
            });
        }
        // The records first (M2): the limit is checked for every group at
        // once, and mail that moves always has a record that brings it back.
        let write = SnoozeWrite {
            account,
            origin_path: source.path.clone(),
            snoozed_path,
            wake_at,
            time_zone: clean_zone(&time_zone),
            host_scope,
        };
        let headers: Vec<Vec<String>> = groups
            .iter()
            .map(|(_, list)| list.iter().map(|(_, h)| h.clone()).collect())
            .collect();
        let owner = self.owner.clone();
        let rows = self
            .db()
            .call(move |s| s.snooze_insert_many(&owner, &write, &headers, now))
            .await?
            .map_err(|r| refusal(r, snooze_not_found(0)))?;
        // Only the messages a record kept move (a Message-ID already in
        // another open snooze stays where it is, L10).
        let mut movable = Vec::new();
        for ((_, list), row) in groups.iter().zip(&rows) {
            for (id, h) in list {
                if row.headers.contains(h) {
                    movable.push(*id);
                } else {
                    failed.push(*id);
                }
            }
        }
        // The mark first (in the folder they are in; a move keeps it). Best
        // effort: a server that keeps no keywords still snoozes.
        let mark = KeywordChange {
            keyword: Keyword::snoozed_mark(),
            add: true,
        };
        let moved: Vec<MessageId> = if movable.is_empty() {
            Vec::new()
        } else {
            let marked = ActionSelection {
                folder: source.folder.id,
                messages: movable.clone(),
                conversations: Vec::new(),
            };
            if let Err(err) = self.set_keyword(marked, mark).await {
                tracing::debug!(error = %err, "the snoozed mark was not set");
            }
            // A failed move keeps the records: the wake looks for the mail
            // in the Snoozed folder, and ends a snooze none of whose mail
            // is there.
            let report = self
                .move_messages(
                    ActionSelection {
                        folder: source.folder.id,
                        messages: movable,
                        conversations: Vec::new(),
                    },
                    MoveTarget::Folder(snoozed.id),
                )
                .await?;
            failed.extend(
                report
                    .results
                    .iter()
                    .filter(|r| matches!(r.outcome, ActionOutcome::Failed | ActionOutcome::Gone))
                    .map(|r| r.message),
            );
            report
                .results
                .iter()
                .filter(|r| !matches!(r.outcome, ActionOutcome::Failed | ActionOutcome::Gone))
                .map(|r| r.message)
                .collect()
        };
        // The Snoozed folder as the server has it now, so the list shows them.
        if !moved.is_empty() {
            if let Err(err) = self.sync_folder(snoozed.id).await {
                tracing::debug!(error = %err, "the Snoozed folder was not synchronised");
            }
        }
        let mut snoozed_items = Vec::new();
        for ((_, list), row) in groups.iter().zip(rows) {
            let any_moved = list.iter().any(|(id, _)| moved.contains(id));
            if any_moved {
                snoozed_items.push(self.snooze_view(row).await?);
            } else {
                // Nothing of it moved: nothing to bring back.
                let owner = self.owner.clone();
                let id = row.id;
                self.db()
                    .call(move |s| s.snooze_end(&owner, id, unix_now()))
                    .await?;
            }
        }
        Ok(SnoozeReport {
            snoozed: snoozed_items,
            failed,
        })
    }

    /// The snooze `id`, when it is this owner's and its account one this
    /// scope sees.
    async fn visible_snooze(&self, id: i64) -> Result<SnoozeRow> {
        let owner = self.owner.clone();
        let row = self
            .db()
            .read(move |s| s.snooze_item(&owner, id))
            .await?
            .ok_or_else(|| snooze_not_found(id))?;
        self.check_visible(row.account, snooze_not_found(id))
            .await?;
        Ok(row)
    }

    async fn snooze_view(&self, row: SnoozeRow) -> Result<SnoozedItem> {
        let folders = self.account_folders(row.account).await?;
        self.snooze_view_in(row, &folders).await
    }

    /// The Snoozed folder snooze `row` waits in (M3): the one its mail went
    /// to, kept on the row.
    async fn snooze_path_of(&self, row: &SnoozeRow) -> Result<Option<String>> {
        if row.snoozed_path.is_empty() {
            let owner = self.owner.clone();
            let account = row.account;
            return self
                .db()
                .read(move |s| s.snoozed_folder_path(&owner, account))
                .await;
        }
        Ok(Some(row.snoozed_path.clone()))
    }

    /// [`Self::snooze_view`] with the account's folders read already (L9:
    /// the list reads them once per account).
    async fn snooze_view_in(
        &self,
        row: SnoozeRow,
        folders: &[(Folder, String)],
    ) -> Result<SnoozedItem> {
        let snoozed_path = self.snooze_path_of(&row).await?;
        let folder_missing = matches!(row.state, SnoozeState::Snoozed | SnoozeState::Waking)
            && !snoozed_path
                .as_ref()
                .is_some_and(|p| folders.iter().any(|(f, fp)| fp == p && f.selectable));
        let here = match row.state {
            SnoozeState::Woken => row.back_path.clone(),
            _ => snoozed_path,
        };
        let owner = self.owner.clone();
        let (account, headers) = (row.account, row.headers.clone());
        let messages = match here {
            Some(path) => {
                self.db()
                    .read(move |s| s.snooze_messages_in(&owner, account, &path, &headers))
                    .await?
            }
            None => Vec::new(),
        };
        let origin_name = folders
            .iter()
            .find(|(_, p)| *p == row.origin_path)
            .map_or_else(
                || {
                    row.origin_path
                        .rsplit(['/', '.'])
                        .next()
                        .unwrap_or(&row.origin_path)
                        .to_owned()
                },
                |(f, _)| f.name.clone(),
            );
        let back_in = row
            .back_path
            .as_ref()
            .and_then(|p| folders.iter().find(|(_, fp)| fp == p))
            .map(|(f, _)| f.id);
        let newest = messages.first();
        Ok(SnoozedItem {
            id: row.id,
            account_id: row.account,
            wake_at: row.wake_at,
            time_zone: row.time_zone,
            state: row.state,
            origin_name,
            woke_because: row.woke_because,
            woke_at: row.woke_at,
            back_in,
            messages: messages.iter().map(|m| m.id).collect(),
            conversation: newest.map(|m| m.conversation),
            subject: newest.and_then(|m| m.subject.clone()).unwrap_or_default(),
            from: newest.and_then(|m| m.from.first().cloned()),
            count: u32::try_from(row.headers.len()).unwrap_or(u32::MAX),
            folder_missing,
        })
    }

    /// The owner's snoozed conversations (and those back from snooze this
    /// week) of the accounts this scope sees.
    pub(crate) async fn snoozed_items(&self) -> Result<Vec<SnoozedItem>> {
        let seen: Vec<AccountId> = self.accounts().await?.iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let now = unix_now();
        let rows = self.db().read(move |s| s.snooze_list(&owner, now)).await?;
        let mut folders: Vec<(AccountId, Vec<(Folder, String)>)> = Vec::new();
        let mut items = Vec::new();
        for row in rows.into_iter().filter(|r| seen.contains(&r.account)) {
            if !folders.iter().any(|(a, _)| *a == row.account) {
                folders.push((row.account, self.account_folders(row.account).await?));
            }
            let list = folders
                .iter()
                .find(|(a, _)| *a == row.account)
                .map_or(&[][..], |(_, l)| l.as_slice());
            items.push(self.snooze_view_in(row, list).await?);
        }
        Ok(items)
    }

    /// Change Time (D29) for snooze `id`.
    pub(crate) async fn change_snooze_time(
        &self,
        id: i64,
        wake_at: i64,
        time_zone: String,
    ) -> Result<SnoozedItem> {
        let now = unix_now();
        self.visible_snooze(id).await?;
        check_wake_time(wake_at, now).map_err(time_refused)?;
        let owner = self.owner.clone();
        let zone = clean_zone(&time_zone);
        let row = self
            .db()
            .call(move |s| s.snooze_set_time(&owner, id, wake_at, &zone, now))
            .await?
            .map_err(|r| refusal(r, snooze_not_found(id)))?;
        self.snooze_view(row).await
    }

    /// Wake Now (D29): brings snooze `id` back at once.
    pub(crate) async fn wake_snoozed(&self, id: i64) -> Result<WakeReport> {
        let row = self.visible_snooze(id).await?;
        if row.state == SnoozeState::Waking {
            return Err(refusal(LaterRefusal::Busy, snooze_not_found(id)));
        }
        let owner = self.owner.clone();
        let now = unix_now();
        let claimed = self
            .db()
            .call(move |s| s.snooze_claim(&owner, id, None, now))
            .await?
            .ok_or_else(|| snooze_not_found(id))?;
        self.wake_claimed(claimed, WakeReason::ByHand).await
    }

    /// Wakes snooze `id` if its time came (the host's worker, D24). `None`:
    /// not due, or another waker has it.
    pub(crate) async fn run_snooze_wake(&self, id: i64) -> Result<Option<WakeReport>> {
        let owner = self.owner.clone();
        let now = unix_now();
        let claimed = self
            .db()
            .call(move |s| s.snooze_claim(&owner, id, Some(now), now))
            .await?;
        let Some(row) = claimed else { return Ok(None) };
        if self
            .check_visible(row.account, snooze_not_found(id))
            .await
            .is_err()
        {
            // Not this scope's to wake now (the mailbox is unlinked): held,
            // tried again later.
            self.finish_wake(
                &row,
                SnoozeState::Snoozed,
                None,
                None,
                Some(now + WAKE_RETRY_SECS),
            )
            .await?;
            return Ok(None);
        }
        self.wake_claimed(row, WakeReason::Time).await.map(Some)
    }

    /// Brings back early the snoozed conversations that got a new reply from
    /// someone else (D25). At most [`REPLY_CHECKS`] are looked at per call.
    pub(crate) async fn wake_for_replies(&self) -> Result<Vec<WakeReport>> {
        let seen: Vec<crate::model::Account> = self.accounts().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        // The ones looked at longest ago first (M4): every snooze gets its
        // turn, however many the owner has.
        let rows = self
            .db()
            .call(move |s| s.snooze_reply_turn(&owner, REPLY_CHECKS, now))
            .await?;
        let mut woken = Vec::new();
        for row in rows {
            let Some(account) = seen.iter().find(|a| a.id == row.account) else {
                continue;
            };
            let Some(snoozed_path) = self.snooze_path_of(&row).await? else {
                continue;
            };
            let own = account.config.email.to_ascii_lowercase();
            let owner = self.owner.clone();
            let (acc, headers, since) = (row.account, row.headers.clone(), row.created_at);
            let replies = self
                .db()
                .read(move |s| {
                    let here = s.snooze_messages_in(&owner, acc, &snoozed_path, &headers)?;
                    let mut conversations: Vec<_> = here.iter().map(|m| m.conversation).collect();
                    conversations.dedup();
                    s.snooze_replies(&owner, acc, &snoozed_path, &conversations, &headers, since)
                })
                .await?;
            let from_others = replies.iter().any(|from| {
                !from.is_empty() && from.iter().all(|a| a.address.to_ascii_lowercase() != own)
            });
            if !from_others {
                continue;
            }
            let owner = self.owner.clone();
            let id = row.id;
            let claimed = self
                .db()
                .call(move |s| s.snooze_claim(&owner, id, None, now))
                .await?;
            if let Some(claimed) = claimed {
                match self.wake_claimed(claimed, WakeReason::NewReply).await {
                    Ok(report) => woken.push(report),
                    Err(err) => tracing::info!(error = %err, "a snooze was not woken early"),
                }
            }
        }
        Ok(woken)
    }

    async fn finish_wake(
        &self,
        row: &SnoozeRow,
        state: SnoozeState,
        because: Option<WakeReason>,
        back_path: Option<String>,
        retry_at: Option<i64>,
    ) -> Result<SnoozeRow> {
        let owner = self.owner.clone();
        let id = row.id;
        let claim = row.claim.clone().unwrap_or_default();
        let now = unix_now();
        self.db()
            .call(move |s| {
                s.snooze_finish(
                    &owner,
                    id,
                    &claim,
                    state,
                    because,
                    back_path.as_deref(),
                    retry_at,
                    now,
                )?;
                s.snooze_item(&owner, id)
            })
            .await?
            .ok_or_else(|| snooze_not_found(id))
    }

    /// Moves the claimed snooze's messages back where they came from (the
    /// Inbox when that folder is gone, D23), marks them unread (D21) and
    /// takes the mark off. Nothing is deleted.
    #[allow(clippy::too_many_lines)] // One move back, step by step, each step recorded.
    async fn wake_claimed(&self, row: SnoozeRow, because: WakeReason) -> Result<WakeReport> {
        let retry = |scope: &Self, row: &SnoozeRow| {
            let (scope, row) = (scope.clone(), row.clone());
            async move {
                scope
                    .finish_wake(
                        &row,
                        SnoozeState::Snoozed,
                        None,
                        None,
                        Some(unix_now() + WAKE_RETRY_SECS),
                    )
                    .await
            }
        };
        let folders = match self.account_folders(row.account).await {
            Ok(f) => f,
            Err(err) => {
                retry(self, &row).await?;
                return Err(err);
            }
        };
        let origin = folders
            .iter()
            .find(|(f, p)| *p == row.origin_path && f.selectable)
            .or_else(|| {
                folders
                    .iter()
                    .find(|(f, _)| f.role == Some(FolderRole::Inbox))
            })
            .cloned();
        let Some((origin, origin_path)) = origin else {
            retry(self, &row).await?;
            return Err(Error::Refused(
                "The folder to bring the mail back to is not there.".into(),
            ));
        };
        let to_inbox_instead = origin_path != row.origin_path;
        // The Snoozed folder this snooze's mail went to (M3). Gone (renamed
        // or removed on the mail server): the snooze stays open and is
        // tried again; it is never ended for that.
        let snoozed_path = self.snooze_path_of(&row).await?;
        let Some((snoozed_folder, _)) = snoozed_path
            .as_ref()
            .and_then(|p| folders.iter().find(|(f, fp)| fp == p && f.selectable))
            .cloned()
        else {
            retry(self, &row).await?;
            return Err(Error::Refused(
                "The Snoozed folder this mail waits in is not there any more.".into(),
            ));
        };
        if let Err(err) = self.sync_folder(snoozed_folder.id).await {
            retry(self, &row).await?;
            return Err(err);
        }
        let owner = self.owner.clone();
        let snoozed_at = snoozed_path.unwrap_or_default();
        let (acc, headers) = (row.account, row.headers.clone());
        let in_snoozed = self
            .db()
            .read(move |s| s.snooze_messages_in(&owner, acc, &snoozed_at, &headers))
            .await?;
        if in_snoozed.is_empty() {
            // Moved out of Snoozed by hand (or gone): the snooze ends.
            let row = self
                .finish_wake(&row, SnoozeState::Ended, Some(because), None, None)
                .await?;
            return Ok(WakeReport {
                item: self.snooze_view(row).await?,
                to_inbox_instead: false,
            });
        }
        let report = self
            .move_messages(
                ActionSelection {
                    folder: snoozed_folder.id,
                    messages: in_snoozed.iter().map(|m| m.id).collect(),
                    conversations: Vec::new(),
                },
                MoveTarget::Folder(origin.id),
            )
            .await;
        // Any message still in Snoozed keeps the snooze open (M2): tried
        // again later, so nothing is left there without a record.
        let left = report.as_ref().map_or(true, |r| {
            r.results.iter().any(|x| x.outcome == ActionOutcome::Failed)
        });
        // The ones moved back now (by their Message-ID): only these are
        // marked unread.
        let moved_headers: Vec<String> = match &report {
            Ok(r) => in_snoozed
                .iter()
                .filter(|m| {
                    r.results
                        .iter()
                        .any(|x| x.message == m.id && x.outcome != ActionOutcome::Failed)
                })
                .map(|m| m.header.clone())
                .collect(),
            Err(_) => Vec::new(),
        };
        // Where they are now: unread, without the mark (best effort).
        if !moved_headers.is_empty() {
            if let Err(err) = self.sync_folder(origin.id).await {
                tracing::debug!(error = %err, "the folder woken mail went to was not synchronised");
            }
        }
        let owner = self.owner.clone();
        let (acc, path) = (row.account, origin_path.clone());
        let back = if moved_headers.is_empty() {
            Vec::new()
        } else {
            self.db()
                .read(move |s| s.snooze_messages_in(&owner, acc, &path, &moved_headers))
                .await?
        };
        if left {
            self.mark_woken(&back, origin.id).await;
            retry(self, &row).await?;
            return Err(report.err().unwrap_or_else(|| {
                Error::Refused("The mail server did not move all the mail back.".into())
            }));
        }
        self.mark_woken(&back, origin.id).await;
        let row = self
            .finish_wake(
                &row,
                SnoozeState::Woken,
                Some(because),
                Some(origin_path.clone()),
                None,
            )
            .await?;
        Ok(WakeReport {
            item: self.snooze_view(row).await?,
            to_inbox_instead,
        })
    }

    /// Marks mail moved back from Snoozed unread and takes the snoozed mark
    /// off (D21; best effort).
    async fn mark_woken(&self, back: &[crate::store::later::SnoozedMessage], folder: FolderId) {
        if back.is_empty() {
            return;
        }
        let selection = ActionSelection {
            folder,
            messages: back.iter().map(|m| m.id).collect(),
            conversations: Vec::new(),
        };
        if let Err(err) = self
            .set_flags(
                selection.clone(),
                FlagChange {
                    seen: Some(false),
                    flagged: None,
                },
            )
            .await
        {
            tracing::debug!(error = %err, "woken mail was not marked unread");
        }
        let unmark = KeywordChange {
            keyword: Keyword::snoozed_mark(),
            add: false,
        };
        if let Err(err) = self.set_keyword(selection, unmark).await {
            tracing::debug!(error = %err, "the snoozed mark was not taken off");
        }
    }
}
