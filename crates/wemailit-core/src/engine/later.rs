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
    ScheduleState, ScheduledRun, ScheduledSend, SendBudget, SnoozeReport, SnoozeState,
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

    async fn schedule_view(&self, row: ScheduleRow) -> Result<ScheduledSend> {
        self.db().read(move |s| s.later_view(row)).await
    }

    /// Saves `draft` in Drafts with its time and schedules it (D4). One
    /// item per draft: scheduling a draft again (Keep Schedule after an
    /// edit, D6) changes its item.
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
    /// Not Sent one, and one that May Have Been Sent when the person asks
    /// again (with a new key). Never one being sent.
    pub(crate) async fn send_scheduled_now(&self, id: i64) -> Result<ScheduledRun> {
        let before = self.visible_schedule(id).await?;
        match before.state {
            ScheduleState::Sending => {
                return Err(refusal(LaterRefusal::Busy, scheduled_not_found(id)));
            }
            // Sent, or kept as a draft: nothing to send here.
            ScheduleState::Sent | ScheduleState::Kept => return Err(scheduled_not_found(id)),
            _ => {}
        }
        let owner = self.owner.clone();
        let now = unix_now();
        let claimed = self
            .db()
            .call(move |s| {
                s.later_claim(
                    &owner,
                    id,
                    &[
                        ScheduleState::Waiting,
                        ScheduleState::Paused,
                        ScheduleState::NotSent,
                        ScheduleState::MaybeSent,
                    ],
                    None,
                    now,
                )
            })
            .await?;
        let Some(row) = claimed else {
            return Err(refusal(LaterRefusal::Busy, scheduled_not_found(id)));
        };
        let key = if before.state == ScheduleState::MaybeSent {
            again_key(&row, row.attempts)
        } else {
            schedule_key(row.id, &row.draft_id, row.revision)
        };
        self.send_claimed(row, key, true).await
    }

    /// Sends item `id` if it is due (the host's worker, D8 and D9): claimed
    /// first; held (never sent) when the host's checks say so; Not Sent
    /// (asked about) when the first try would be more than an hour late.
    pub(crate) async fn run_scheduled_send(
        &self,
        id: i64,
        check: HostCheck,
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
            return self
                .finish_send(&row, &claim, ScheduleState::NotSent, Some(problem), None)
                .await
                .map(|item| ScheduledRun::NotSent { item });
        }
        let key = schedule_key(row.id, &row.draft_id, row.revision);
        self.send_claimed(row, key, false).await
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
        let result = self.send_copy(&row, key).await;
        let (state, problem, next, refused) = match result {
            Ok(Ok(outcome)) => {
                let refused: Vec<String> = outcome
                    .report
                    .rejected
                    .iter()
                    .map(|r| r.address.clone())
                    .collect();
                let problem = (!refused.is_empty()).then_some(ScheduleProblem::SomeRefused);
                (ScheduleState::Sent, problem, None, refused)
            }
            Ok(Err(problem)) => (ScheduleState::NotSent, Some(problem), None, Vec::new()),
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
            ScheduledRun::Sent { item }
        } else {
            ScheduledRun::NotSent { item }
        })
    }

    /// Reads the scheduled copy back and sends it. `Ok(Err(_))`: not sent,
    /// for a reason that is not an error of the send (the copy changed or
    /// is gone).
    async fn send_copy(
        &self,
        row: &ScheduleRow,
        key: String,
    ) -> Result<std::result::Result<super::SendOutcome, ScheduleProblem>> {
        let key = IdempotencyKey::new(key)
            .map_err(|_| Error::Internal("a scheduled send's key".into()))?;
        // The Drafts folder as the server has it now: a copy changed or
        // removed elsewhere is not sent (D11).
        if let Some(place) = self.find_drafts_folder(row.account).await? {
            self.sync_folder(place.folder.id).await?;
        } else {
            return Ok(Err(ScheduleProblem::DraftGone));
        }
        let opened = match self.open_draft(row.message).await {
            Ok(o) => o,
            Err(Error::NotFound { .. }) => return Ok(Err(ScheduleProblem::DraftGone)),
            Err(e) => return Err(e),
        };
        if opened.draft_id.as_deref() != Some(row.draft_id.as_str())
            || opened.revision != Some(row.revision)
        {
            return Ok(Err(ScheduleProblem::ChangedElsewhere));
        }
        let draft = draft_from_copy(&opened, &row.draft_id);
        let outcome = self.send_message(row.account, draft, Some(key)).await?;
        Ok(Ok(outcome))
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
        let Some((snoozed, _)) = self.snoozed_place(account).await? else {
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
        let mut movable = Vec::new();
        let mut groups: Vec<(crate::model::ConversationId, Vec<(MessageId, String)>)> = Vec::new();
        for (id, m) in found {
            match m.and_then(|m| m.message_id_header.clone().map(|h| (m.conversation_id, h))) {
                Some((conversation, header)) if !header.is_empty() => {
                    movable.push(id);
                    match groups.iter_mut().find(|(c, _)| *c == conversation) {
                        Some((_, list)) => list.push((id, header)),
                        None => groups.push((conversation, vec![(id, header)])),
                    }
                }
                _ => failed.push(id),
            }
        }
        if movable.is_empty() {
            return Ok(SnoozeReport {
                snoozed: Vec::new(),
                failed,
            });
        }
        // The mark first (in the folder they are in; a move keeps it). Best
        // effort: a server that keeps no keywords still snoozes.
        let mark = KeywordChange {
            keyword: Keyword::snoozed_mark(),
            add: true,
        };
        let marked = ActionSelection {
            folder: source.folder.id,
            messages: movable.clone(),
            conversations: Vec::new(),
        };
        if let Err(err) = self.set_keyword(marked, mark).await {
            tracing::debug!(error = %err, "the snoozed mark was not set");
        }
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
        let moved: Vec<MessageId> = report
            .results
            .iter()
            .filter(|r| !matches!(r.outcome, ActionOutcome::Failed | ActionOutcome::Gone))
            .map(|r| r.message)
            .collect();
        failed.extend(
            report
                .results
                .iter()
                .filter(|r| matches!(r.outcome, ActionOutcome::Failed | ActionOutcome::Gone))
                .map(|r| r.message),
        );
        // The Snoozed folder as the server has it now, so the list shows them.
        if let Err(err) = self.sync_folder(snoozed.id).await {
            tracing::debug!(error = %err, "the Snoozed folder was not synchronised");
        }
        let zone = clean_zone(&time_zone);
        let mut snoozed_items = Vec::new();
        for (_, list) in groups {
            let headers: Vec<String> = list
                .iter()
                .filter(|(id, _)| moved.contains(id))
                .map(|(_, h)| h.clone())
                .collect();
            if headers.is_empty() {
                continue;
            }
            let owner = self.owner.clone();
            let (origin, zone, scope) = (source.path.clone(), zone.clone(), host_scope.clone());
            let row = self
                .db()
                .call(move |s| {
                    s.snooze_insert(
                        &owner, account, &origin, wake_at, &zone, &scope, &headers, now,
                    )
                })
                .await?
                .map_err(|r| refusal(r, snooze_not_found(0)))?;
            snoozed_items.push(self.snooze_view(row).await?);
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
        let snoozed_path = self.snoozed_place(row.account).await?.map(|(_, p)| p);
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
        })
    }

    /// The owner's snoozed conversations (and those back from snooze this
    /// week) of the accounts this scope sees.
    pub(crate) async fn snoozed_items(&self) -> Result<Vec<SnoozedItem>> {
        let seen: Vec<AccountId> = self.accounts().await?.iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let now = unix_now();
        let rows = self.db().read(move |s| s.snooze_list(&owner, now)).await?;
        let mut items = Vec::new();
        for row in rows.into_iter().filter(|r| seen.contains(&r.account)) {
            items.push(self.snooze_view(row).await?);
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
        let rows = self.db().read(move |s| s.snooze_list(&owner, now)).await?;
        let mut woken = Vec::new();
        for row in rows
            .into_iter()
            .filter(|r| r.state == SnoozeState::Snoozed)
            .take(REPLY_CHECKS)
        {
            let Some(account) = seen.iter().find(|a| a.id == row.account) else {
                continue;
            };
            let Some((_, snoozed_path)) = self.snoozed_place(row.account).await? else {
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
        let snoozed = self.snoozed_place(row.account).await?;
        let mut in_snoozed = Vec::new();
        if let Some((folder, path)) = &snoozed {
            if let Err(err) = self.sync_folder(folder.id).await {
                retry(self, &row).await?;
                return Err(err);
            }
            let owner = self.owner.clone();
            let (acc, path, headers) = (row.account, path.clone(), row.headers.clone());
            in_snoozed = self
                .db()
                .read(move |s| s.snooze_messages_in(&owner, acc, &path, &headers))
                .await?;
        }
        if let (Some((folder, _)), false) = (&snoozed, in_snoozed.is_empty()) {
            let report = self
                .move_messages(
                    ActionSelection {
                        folder: folder.id,
                        messages: in_snoozed.iter().map(|m| m.id).collect(),
                        conversations: Vec::new(),
                    },
                    MoveTarget::Folder(origin.id),
                )
                .await;
            let all_failed = report.as_ref().map_or(true, |r| {
                r.results.iter().all(|x| x.outcome == ActionOutcome::Failed)
            });
            if all_failed {
                retry(self, &row).await?;
                return Err(report.err().unwrap_or_else(|| {
                    Error::Refused("The mail server did not move the mail back.".into())
                }));
            }
        }
        // Where they are now: unread, without the mark (best effort).
        if let Err(err) = self.sync_folder(origin.id).await {
            tracing::debug!(error = %err, "the folder woken mail went to was not synchronised");
        }
        let owner = self.owner.clone();
        let (acc, path, headers) = (row.account, origin_path.clone(), row.headers.clone());
        let back = self
            .db()
            .read(move |s| s.snooze_messages_in(&owner, acc, &path, &headers))
            .await?;
        let state = if back.is_empty() && in_snoozed.is_empty() {
            // Moved out of Snoozed by hand (or gone): the snooze ends.
            SnoozeState::Ended
        } else {
            SnoozeState::Woken
        };
        if !back.is_empty() {
            let selection = ActionSelection {
                folder: origin.id,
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
        let row = self
            .finish_wake(
                &row,
                state,
                Some(because),
                (state == SnoozeState::Woken).then(|| origin_path.clone()),
                None,
            )
            .await?;
        Ok(WakeReport {
            item: self.snooze_view(row).await?,
            to_inbox_instead,
        })
    }
}
