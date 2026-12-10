//! Send Later and Snooze (design/mockups/send-later-snooze.html, decisions
//! D1 to D33).
//!
//! Same access class and guard as the other mail routes: the signed-in
//! person's own items only, CSRF on every change. An id that is not the
//! person's, unknown or malformed gives the same `404 not_found`.
//!
//! A scheduled message is a draft in Drafts (with `X-WeMailIt-Send-At`)
//! and a record in this server's mail store. This server sends it while the
//! person is signed out (D8), with the saved mailbox password, only within
//! the reach the session had when it was scheduled, never for a blocked
//! person or an unlinked mailbox (D32), and only while the administrator's
//! switch is on (D31): see [`crate::later`]. Scheduling needs a saved
//! mailbox password (`422` `accountId` `no_saved_password`) and the switch
//! on (`403 method_disabled`).
//!
//! Snooze moves mail to the account's Snoozed folder (made or chosen only
//! when the person asks, D19) and back at its time; nothing is deleted.
//!
//! Neither logs nor audit records name a message, a subject, a recipient or
//! a folder; no credential or token is ever in an answer.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::later::{
    ScheduleProblem, ScheduleState, ScheduledRun, ScheduledSend, SnoozeState, SnoozedFolderChoice,
    SnoozedItem, WakeReason, WakeReport,
};
use wemailit_core::{AccountId, ErrorCode as MailCode, FolderId, MailError};

use super::drafts::{
    own_account, prepare_save, read_save_body, save_error, DraftSavedView, PreparedSave,
    SaveDraftRequest,
};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{addresses, mail_error, not_found, parse_id, MailAccess, MailAddressView};
use super::mail_actions::{action_error, own_folder, selection};
use crate::settings::Errors;

fn field(field: &str, code: &str, message: &str) -> AppError {
    let mut e = Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

/// `403 method_disabled`: the administrator switched off sending and waking
/// mail while people are away (D31).
fn paused_by_administrator() -> AppError {
    AppError::new(
        StatusCode::FORBIDDEN,
        ErrorCode::MethodDisabled,
        "Your administrator has switched off Send Later and Snooze on this server.",
    )
}

/// Whether the administrator's switch (D31) is on.
async fn switch_on(mail: &MailAccess) -> ApiResult<bool> {
    crate::later::switch_on(mail.state())
        .await
        .map_err(AppError::Internal)
}

/// Maps an engine error of these routes: a time out of range, the limits,
/// a folder Snooze is not offered in, no Snoozed folder.
fn later_error(err: &MailError, time_field: &str) -> AppError {
    match (err.code, err.field) {
        (MailCode::InvalidInput, Some("time")) => field(time_field, "out_of_range", &err.message),
        (MailCode::InvalidInput, Some("snoozed_folder")) => {
            field("snoozedFolder", "required", &err.message)
        }
        (MailCode::InvalidInput, Some("folder")) => field("folderId", "not_allowed", &err.message),
        (MailCode::TooLarge, _) if err.message.contains("At most 100") => {
            field(time_field, "too_many", &err.message)
        }
        (MailCode::InvalidInput, Some("may_send_twice")) => {
            field("maySendTwice", "confirm_required", &err.message)
        }
        _ => mail_error(err),
    }
}

// ---------------------------------------------------------------- views

/// Where a scheduled message stands (D5, D13).
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStateView {
    /// Waiting for its time.
    Waiting,
    /// Being edited: never sent while paused (D6).
    Paused,
    /// Being sent now.
    Sending,
    /// Sent.
    Sent,
    /// Not Sent: see `problem`; the person chooses (Send Now, Change Time,
    /// Keep As Draft).
    NotSent,
    /// Kept as a draft (D7).
    Kept,
    /// May have been sent (the connection broke after the message was
    /// handed over): never tried again by itself; sent or scheduled again
    /// only with `maySendTwice` (it may go out twice).
    MaybeSent,
    /// Held For Your Check (`problem` `credentials_changed`): the person's
    /// sign-in or saved mailbox password changed after it was scheduled.
    /// Never sent by itself: Send Now, Change Time (resumes it), Keep As
    /// Draft, or `POST /mail/scheduled/resume-held`.
    Held,
}

/// Why a scheduled message was not sent.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleProblemView {
    /// The mail server could not be reached (also after the tries).
    Unavailable,
    /// The mail server refused the password.
    PasswordRefused,
    /// No mailbox password is saved.
    NoPassword,
    /// The draft was changed elsewhere (D11).
    ChangedElsewhere,
    /// The draft is gone.
    DraftGone,
    /// Over the send limits, or too large.
    Limits,
    /// Every recipient was refused.
    RecipientsRefused,
    /// Some recipients were refused (with `sent`).
    SomeRefused,
    /// Held: the person was blocked, the mailbox unlinked or the mail
    /// server changed (D32).
    Held,
    /// Paused By Your Administrator (D31).
    PausedByAdministrator,
    /// More than an hour late (D9): the person chooses.
    Late,
    /// The time passed while it was being edited (D6).
    TimePassedWhileEditing,
    /// The person's WeMailIt password was changed or reset, they signed in
    /// with a recovery code, an administrator made a password link or reset
    /// two-step for them, they used Sign Out Everywhere, or the saved
    /// mailbox password was replaced (with `held`).
    CredentialsChanged,
}

fn state_view(s: ScheduleState) -> ScheduleStateView {
    match s {
        ScheduleState::Waiting => ScheduleStateView::Waiting,
        ScheduleState::Paused => ScheduleStateView::Paused,
        ScheduleState::Sending => ScheduleStateView::Sending,
        ScheduleState::Sent => ScheduleStateView::Sent,
        ScheduleState::NotSent => ScheduleStateView::NotSent,
        ScheduleState::Kept => ScheduleStateView::Kept,
        ScheduleState::MaybeSent => ScheduleStateView::MaybeSent,
        ScheduleState::Held => ScheduleStateView::Held,
    }
}

fn problem_view(p: ScheduleProblem) -> ScheduleProblemView {
    use ScheduleProblem as P;
    use ScheduleProblemView as V;
    match p {
        P::Unavailable => V::Unavailable,
        P::PasswordRefused => V::PasswordRefused,
        P::NoPassword => V::NoPassword,
        P::ChangedElsewhere => V::ChangedElsewhere,
        P::DraftGone => V::DraftGone,
        P::Limits => V::Limits,
        P::RecipientsRefused => V::RecipientsRefused,
        P::SomeRefused => V::SomeRefused,
        P::Held => V::Held,
        P::PausedByAdministrator => V::PausedByAdministrator,
        P::Late => V::Late,
        P::TimePassedWhileEditing => V::TimePassedWhileEditing,
        P::CredentialsChanged => V::CredentialsChanged,
    }
}

/// A scheduled message (Scheduled view, D5).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledView {
    /// Its id.
    pub id: String,
    /// The account it is sent from.
    pub account_id: String,
    /// The scheduled copy in Drafts (open it with `GET
    /// /mail/messages/{messageId}/draft`).
    pub message_id: String,
    /// Whether that copy is stored here.
    pub message_stored: bool,
    /// The draft's id.
    pub draft_id: String,
    /// When it is sent (Unix seconds).
    pub send_at: i64,
    /// The time zone it was chosen in (only shown).
    pub time_zone: String,
    /// Where it stands.
    pub state: ScheduleStateView,
    /// Why it was not sent.
    pub problem: Option<ScheduleProblemView>,
    /// Tries so far.
    pub attempts: u32,
    /// When it is tried next while waiting.
    pub next_try_at: i64,
    /// When it went out.
    pub sent_at: Option<i64>,
    /// Recipients the mail server refused.
    pub refused: Vec<String>,
    /// The subject.
    pub subject: String,
    /// The first recipients.
    pub to: Vec<MailAddressView>,
}

fn scheduled_view(s: &ScheduledSend) -> ScheduledView {
    ScheduledView {
        id: s.id.to_string(),
        account_id: s.account_id.0.to_string(),
        message_id: s.message.0.to_string(),
        message_stored: s.message_stored,
        draft_id: s.draft_id.clone(),
        send_at: s.send_at,
        time_zone: s.time_zone.clone(),
        state: state_view(s.state),
        problem: s.problem.map(problem_view),
        attempts: s.attempts,
        next_try_at: s.next_try_at,
        sent_at: s.sent_at,
        refused: s.refused.clone(),
        subject: s.subject.clone(),
        to: addresses(&s.to),
    }
}

/// Whether an account can schedule (D8: greyed without a saved password).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleAbilityView {
    /// The account.
    pub account_id: String,
    /// Send Later is offered.
    pub can_schedule: bool,
    /// Snooze is offered.
    pub can_snooze: bool,
    /// Why not: `no_saved_password` or `paused_by_administrator`.
    pub reason: Option<String>,
}

/// `GET /mail/scheduled`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledListView {
    /// Waiting, paused, being sent and Not Sent, the soonest first.
    pub items: Vec<ScheduledView>,
    /// What each account can do.
    pub accounts: Vec<ScheduleAbilityView>,
    /// The administrator switched sending while away off (D31): Send Later
    /// and Snooze are hidden, waiting items are Paused By Your
    /// Administrator.
    pub paused_by_administrator: bool,
}

/// The body of `POST /mail/accounts/{accountId}/scheduled`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleRequest {
    /// The draft, exactly as a draft save (`PUT
    /// /mail/accounts/{accountId}/drafts`): it is saved in Drafts with its
    /// time. With the `draftId` of a draft already scheduled, its schedule
    /// changes (Keep Schedule after an edit, D6).
    pub draft: SaveDraftRequest,
    /// When to send (Unix seconds): at least 2 minutes and at most a year
    /// ahead (D14).
    pub send_at: i64,
    /// The time zone it was chosen in, an IANA name (only shown; D3).
    #[serde(default)]
    pub time_zone: String,
    /// The person confirmed that a message that May Have Been Sent may go
    /// out twice (needed to schedule it again).
    #[serde(default)]
    pub may_send_twice: bool,
}

/// The answer to a schedule.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSavedView {
    /// The draft as saved.
    pub saved: DraftSavedView,
    /// The scheduled message.
    pub item: ScheduledView,
}

/// The body of `PUT /mail/scheduled/{scheduledId}/time`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleTimeRequest {
    /// The new time (Unix seconds), 2 minutes to a year ahead.
    pub send_at: i64,
    /// The time zone it was chosen in.
    #[serde(default)]
    pub time_zone: String,
    /// The person confirmed that a message that May Have Been Sent may go
    /// out twice (needed to give it a new time).
    #[serde(default)]
    pub may_send_twice: bool,
}

/// The query of `POST /mail/scheduled/{scheduledId}/send-now`.
#[derive(Debug, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only; the query is read by `may_send_twice`
pub struct SendNowQuery {
    /// `true`: the person confirmed that a message that May Have Been Sent
    /// may go out twice (needed to send it again). Nothing else is accepted
    /// in the query.
    #[param(rename = "maySendTwice")]
    may_send_twice: Option<bool>,
}

/// Reads the query of Send Now: empty, or `maySendTwice=true|false`.
fn may_send_twice(query: Option<&str>) -> ApiResult<bool> {
    match query.unwrap_or_default() {
        "" | "maySendTwice=false" => Ok(false),
        "maySendTwice=true" => Ok(true),
        _ => Err(field(
            "maySendTwice",
            "invalid",
            "Give maySendTwice=true or nothing.",
        )),
    }
}

/// The answer to Resume All.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResumedView {
    /// The messages put back on the schedule.
    pub items: Vec<ScheduledView>,
}

/// What a Send Now did.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcomeView {
    /// Sent.
    Sent,
    /// Not sent: see the item's `problem` (or `maybe_sent`).
    NotSent,
}

/// The answer to Send Now.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledRunView {
    /// What happened.
    pub outcome: RunOutcomeView,
    /// The item afterwards.
    pub item: ScheduledView,
}

/// Where a snooze stands.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SnoozeStateView {
    /// Snoozed until its time.
    Snoozed,
    /// Being woken now.
    Waking,
    /// Back From Snooze (D21).
    Woken,
    /// Ended: moved out of Snoozed by hand.
    Ended,
}

/// Why it woke.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WakeReasonView {
    /// Its time came.
    Time,
    /// Wake Now.
    ByHand,
    /// A new reply from someone else (D25).
    NewReply,
}

/// A snoozed conversation.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedView {
    /// Its id.
    pub id: String,
    /// The account.
    pub account_id: String,
    /// When it comes back (Unix seconds).
    pub wake_at: i64,
    /// The time zone it was chosen in.
    pub time_zone: String,
    /// Where it stands.
    pub state: SnoozeStateView,
    /// The folder it came from and goes back to.
    pub origin_name: String,
    /// Why it woke.
    pub woke_because: Option<WakeReasonView>,
    /// When it woke.
    pub woke_at: Option<i64>,
    /// The folder it went back to.
    pub back_in_folder_id: Option<String>,
    /// Its messages where they are now.
    pub message_ids: Vec<String>,
    /// Their conversation where they are now.
    pub conversation_id: Option<String>,
    /// The newest message's subject.
    pub subject: String,
    /// The newest message's sender.
    pub from: Option<MailAddressView>,
    /// How many messages.
    pub count: u32,
    /// The Snoozed folder it waits in is not there any more (renamed or
    /// removed on the mail server): it stays snoozed and is woken once the
    /// folder is back, or its mail is moved by hand.
    pub folder_missing: bool,
}

fn snoozed_view(s: &SnoozedItem) -> SnoozedView {
    SnoozedView {
        id: s.id.to_string(),
        account_id: s.account_id.0.to_string(),
        wake_at: s.wake_at,
        time_zone: s.time_zone.clone(),
        state: match s.state {
            SnoozeState::Snoozed => SnoozeStateView::Snoozed,
            SnoozeState::Waking => SnoozeStateView::Waking,
            SnoozeState::Woken => SnoozeStateView::Woken,
            SnoozeState::Ended => SnoozeStateView::Ended,
        },
        origin_name: s.origin_name.clone(),
        woke_because: s.woke_because.map(|w| match w {
            WakeReason::Time => WakeReasonView::Time,
            WakeReason::ByHand => WakeReasonView::ByHand,
            WakeReason::NewReply => WakeReasonView::NewReply,
        }),
        woke_at: s.woke_at,
        back_in_folder_id: s.back_in.map(|f| f.0.to_string()),
        message_ids: s.messages.iter().map(|m| m.0.to_string()).collect(),
        conversation_id: s.conversation.map(|c| c.0.to_string()),
        subject: s.subject.clone(),
        from: s
            .from
            .as_ref()
            .and_then(|f| addresses(std::slice::from_ref(f)).into_iter().next()),
        count: s.count,
        folder_missing: s.folder_missing,
    }
}

/// `GET /mail/snoozed`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedListView {
    /// Snoozed, and back from snooze this week.
    pub items: Vec<SnoozedView>,
    /// The administrator switched waking while away off (D31).
    pub paused_by_administrator: bool,
}

/// The body of `POST /mail/folders/{folderId}/snooze`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<String>,
    /// Conversations with messages in the folder (only those messages move).
    #[serde(default)]
    pub conversation_ids: Vec<String>,
    /// When they come back (Unix seconds), at most a year ahead.
    pub wake_at: i64,
    /// The time zone it was chosen in.
    #[serde(default)]
    pub time_zone: String,
}

/// What a snooze did.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnoozeReportView {
    /// One per conversation snoozed.
    pub snoozed: Vec<SnoozedView>,
    /// Messages not moved (left where they were).
    pub failed: Vec<String>,
}

/// The body of `PUT /mail/snoozed/{snoozeId}/time`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeTimeRequest {
    /// The new time (Unix seconds).
    pub wake_at: i64,
    /// The time zone it was chosen in.
    #[serde(default)]
    pub time_zone: String,
}

/// What a wake did.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WakeReportView {
    /// The item afterwards.
    pub item: SnoozedView,
    /// Its folder was gone: it went to the Inbox (D23).
    pub to_inbox_instead: bool,
}

fn wake_view(w: &WakeReport) -> WakeReportView {
    WakeReportView {
        item: snoozed_view(&w.item),
        to_inbox_instead: w.to_inbox_instead,
    }
}

/// The account's Snoozed folder (D19).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedFolderView {
    /// The folder used for Snooze, when one was made or chosen.
    pub folder_id: Option<String>,
    /// A folder named Snoozed already there, to offer.
    pub suggested_folder_id: Option<String>,
}

/// The body of `PUT /mail/accounts/{accountId}/snoozed-folder`: exactly one
/// of `create` and `folderId`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozedFolderRequest {
    /// Create Snoozed Folder: makes "Snoozed" on the mail server.
    #[serde(default)]
    pub create: bool,
    /// Choose A Folder: one of the account's own folders.
    #[serde(default)]
    pub folder_id: Option<String>,
}

fn folder_view(f: &wemailit_core::SnoozedFolder) -> SnoozedFolderView {
    SnoozedFolderView {
        folder_id: f.folder.map(|x| x.0.to_string()),
        suggested_folder_id: f.suggested.map(|x| x.0.to_string()),
    }
}

// ------------------------------------------------------------- handlers

/// The person's scheduled messages, and what each account can do (D5, D8,
/// D31).
#[utoipa::path(
    get,
    path = "/mail/scheduled",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The scheduled messages", body = ScheduledListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin", body = ApiError),
    )
)]
pub async fn list_scheduled(mail: MailAccess) -> ApiResult<Json<ScheduledListView>> {
    let on = switch_on(&mail).await?;
    let mut items = mail
        .mail()
        .scheduled_sends()
        .await
        .map_err(|e| mail_error(&e))?;
    // A waiting message made before the person's credentials changed is
    // held now, not only at its time (M5): the list shows what will happen.
    let mark = mail.later_stamp().await?;
    let mark = mark.split_once('#').map(|(_, m)| m.to_owned());
    let stale = items.iter().any(|i| {
        matches!(i.state, ScheduleState::Waiting | ScheduleState::Paused)
            && i.host_scope.split_once('#').map(|(_, m)| m.to_owned()) != mark
    });
    if stale {
        mail.mail()
            .hold_scheduled_for_check()
            .await
            .map_err(|e| mail_error(&e))?;
        items = mail
            .mail()
            .scheduled_sends()
            .await
            .map_err(|e| mail_error(&e))?;
    }
    let accounts = mail
        .mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .map(|a| {
            let saved = mail.has_stored_password(a.id);
            let reason = if !on {
                Some("paused_by_administrator".to_owned())
            } else if !saved {
                Some("no_saved_password".to_owned())
            } else {
                None
            };
            ScheduleAbilityView {
                account_id: a.id.0.to_string(),
                can_schedule: on && saved,
                can_snooze: on,
                reason,
            }
        })
        .collect();
    Ok(Json(ScheduledListView {
        items: items.iter().map(scheduled_view).collect(),
        accounts,
        paused_by_administrator: !on,
    }))
}

/// Send Later: saves the draft in Drafts with its time and schedules it
/// (D4). This server sends it at its time while the person is signed out,
/// with the saved mailbox password (D8).
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/scheduled",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    request_body = ScheduleRequest,
    responses(
        (status = 200, description = "Saved and scheduled", body = ScheduleSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected`, or `method_disabled`: the administrator switched Send Later off (D31)", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 413, description = "`payload_too_large` or `message_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `sendAt` (`out_of_range`: less than 2 minutes or more than a year ahead; `too_many`: 100 already waiting), `accountId` `no_saved_password`, or a field of the draft as in a draft save; `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn schedule_send(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_drafts()?;
    let account = own_account(&mail, &account).await?;
    if !switch_on(&mail).await? {
        return Err(paused_by_administrator());
    }
    if !mail.has_stored_password(account.id) {
        return Err(field(
            "accountId",
            "no_saved_password",
            "Send Later needs your mailbox password saved on this server.",
        ));
    }
    let limits = mail.limits();
    let (request, slot): (ScheduleRequest, _) = match read_save_body(&mail, req).await? {
        Ok(read) => read,
        Err(res) => return Ok(*res),
    };
    let ScheduleRequest {
        draft,
        send_at,
        time_zone,
        may_send_twice,
    } = request;
    let PreparedSave {
        draft,
        has_link,
        draft_id,
        manual: _,
    } = prepare_save(&mail, &account, draft, &limits).await?;
    let scope = mail.later_stamp().await?;
    let task_mail = mail.clone();
    let account_id = account.id;
    let joined = tokio::spawn(async move {
        let _slot = slot;
        task_mail
            .mail()
            .schedule_send(
                account_id,
                draft_id,
                draft,
                send_at,
                time_zone,
                scope,
                may_send_twice,
            )
            .await
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("schedule task failed: {e}")))?;
    match joined {
        Ok(s) => {
            mail.audit_mail(
                "mail.send_later_scheduled",
                serde_json::json!({ "account": account_id.0, "item": s.item.id }),
            )
            .await?;
            Ok(Json(ScheduleSavedView {
                item: scheduled_view(&s.item),
                saved: DraftSavedView::from(s.saved),
            })
            .into_response())
        }
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(mail.password_rejected(account_id, &e).await)
        }
        Err(e)
            if e.field == Some("time")
                || e.field == Some("may_send_twice")
                || e.message.contains("At most 100") =>
        {
            Err(later_error(&e, "sendAt"))
        }
        Err(e) => Err(save_error(&e, has_link, &limits)),
    }
}

fn item_id(raw: &str) -> ApiResult<i64> {
    parse_id(raw)
}

fn small<T: serde::de::DeserializeOwned>(
    headers: &axum::http::HeaderMap,
    body: &axum::body::Bytes,
) -> ApiResult<T> {
    super::extract::require_json(headers)?;
    super::extract::parse_json(body)
}

/// Pauses a scheduled message while it is edited (D6): never sent while
/// paused. Saving it again with `POST /mail/accounts/{accountId}/scheduled`
/// (Keep Schedule) puts it back; Keep As Draft takes it off.
#[utoipa::path(
    post,
    path = "/mail/scheduled/{scheduledId}/pause",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("scheduledId" = String, Path, description = "Scheduled message id")),
    responses(
        (status = 200, description = "Paused", body = ScheduledView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such scheduled message of yours", body = ApiError),
        (status = 429, description = "`rate_limited`: also while it is being sent", body = ApiError),
    )
)]
pub async fn pause_scheduled(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<ScheduledView>> {
    mail.count_action()?;
    let id = item_id(&id)?;
    let item = mail
        .mail()
        .pause_scheduled(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(scheduled_view(&item)))
}

/// Change Time (D29), or brings a message kept as a draft back on the
/// schedule (Undo of Keep As Draft, D7). The copy in Drafts is saved again
/// with the new time.
#[utoipa::path(
    put,
    path = "/mail/scheduled/{scheduledId}/time",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("scheduledId" = String, Path, description = "Scheduled message id")),
    request_body = ScheduleTimeRequest,
    responses(
        (status = 200, description = "The new time", body = ScheduledView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `method_disabled` (D31)", body = ApiError),
        (status = 404, description = "`not_found`: no such scheduled message of yours (also one sent)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `sendAt` `out_of_range` or `too_many`; `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`: also while it is being sent", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn reschedule_send(
    mail: MailAccess,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<ScheduledView>> {
    mail.count_drafts()?;
    let id = item_id(&id)?;
    let body: ScheduleTimeRequest = small(&headers, &body)?;
    if !switch_on(&mail).await? {
        return Err(paused_by_administrator());
    }
    let _slot = mail.begin_action()?;
    let scope = mail.later_stamp().await?;
    let item = mail
        .mail()
        .reschedule_send(id, body.send_at, body.time_zone, scope, body.may_send_twice)
        .await
        .map_err(|e| later_error(&e, "sendAt"))?;
    mail.audit_mail(
        "mail.send_later_changed",
        serde_json::json!({ "account": item.account_id.0, "item": item.id }),
    )
    .await?;
    Ok(Json(scheduled_view(&item)))
}

/// Keep As Draft (D7): never sent; the draft stays in Drafts without its
/// time. Undo: `PUT /mail/scheduled/{scheduledId}/time`.
#[utoipa::path(
    post,
    path = "/mail/scheduled/{scheduledId}/keep-as-draft",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("scheduledId" = String, Path, description = "Scheduled message id")),
    responses(
        (status = 200, description = "Kept as a draft", body = ScheduledView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such scheduled message of yours", body = ApiError),
        (status = 429, description = "`rate_limited`: also while it is being sent", body = ApiError),
    )
)]
pub async fn keep_as_draft(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<ScheduledView>> {
    mail.count_action()?;
    let id = item_id(&id)?;
    let _slot = mail.begin_action()?;
    let item = mail
        .mail()
        .keep_scheduled_as_draft(id)
        .await
        .map_err(|e| mail_error(&e))?;
    mail.audit_mail(
        "mail.send_later_kept",
        serde_json::json!({ "account": item.account_id.0, "item": item.id }),
    )
    .await?;
    Ok(Json(scheduled_view(&item)))
}

/// Send Now (D18): sends a scheduled message at once (claimed first, so it
/// goes out at most once), also one Not Sent or Held For Your Check; one
/// that May Have Been Sent only with `maySendTwice=true` (the person
/// confirmed it may go out twice). The sending limits count every
/// recipient of the copy; over them it is Not Sent (`limits`).
#[utoipa::path(
    post,
    path = "/mail/scheduled/{scheduledId}/send-now",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("scheduledId" = String, Path, description = "Scheduled message id"), SendNowQuery),
    responses(
        (status = 200, description = "Sent, or not sent with the reason in the item", body = ScheduledRunView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such scheduled message of yours (also one sent)", body = ApiError),
        (status = 422, description = "`validation_failed`: `maySendTwice` `confirm_required` (it may have been sent already) or `invalid`", body = ApiError),
        (status = 429, description = "`rate_limited`: over the sending limits, or it is being sent now", body = ApiError),
    )
)]
pub async fn send_now(
    mail: MailAccess,
    Path(id): Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> ApiResult<Json<ScheduledRunView>> {
    mail.count_action()?;
    let id = item_id(&id)?;
    let twice = may_send_twice(query.as_deref())?;
    mail.check_send_budget(1)?;
    let _slot = mail.begin_send()?;
    // Every recipient of the exact copy, checked right before it goes (M1).
    let budget_mail = mail.clone();
    let budget: wemailit_core::later::SendBudget =
        std::sync::Arc::new(move |n| budget_mail.check_send_budget(n).is_ok());
    let run = mail
        .mail()
        .send_scheduled_now(id, twice, Some(budget))
        .await
        .map_err(|e| later_error(&e, "sendAt"))?;
    let (outcome, item) = match run {
        ScheduledRun::Sent { item, recipients } => {
            mail.count_send(recipients);
            (RunOutcomeView::Sent, item)
        }
        ScheduledRun::NotSent { item } => (RunOutcomeView::NotSent, item),
        ScheduledRun::NotDue => return Err(not_found()),
    };
    mail.audit_mail(
        "mail.send_later_sent_now",
        serde_json::json!({
            "account": item.account_id.0,
            "item": item.id,
            "sent": matches!(outcome, RunOutcomeView::Sent),
        }),
    )
    .await?;
    Ok(Json(ScheduledRunView {
        outcome,
        item: scheduled_view(&item),
    }))
}

/// Resume All: puts every message Held For Your Check back on the schedule
/// at its time (one whose time passed more than an hour ago is then Not
/// Sent, `late`, for the person to choose). Only the signed-in person, in a
/// normal session (recovery sessions are refused), and only their own.
#[utoipa::path(
    post,
    path = "/mail/scheduled/resume-held",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "The messages put back", body = ResumedView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected` or `method_disabled` (D31)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn resume_held(mail: MailAccess) -> ApiResult<Json<ResumedView>> {
    mail.count_action()?;
    if !switch_on(&mail).await? {
        return Err(paused_by_administrator());
    }
    let scope = mail.later_stamp().await?;
    let items = mail
        .mail()
        .resume_held_scheduled(scope)
        .await
        .map_err(|e| mail_error(&e))?;
    mail.audit_mail(
        "mail.send_later_resumed",
        serde_json::json!({ "items": items.iter().map(|i| i.id).collect::<Vec<_>>() }),
    )
    .await?;
    Ok(Json(ResumedView {
        items: items.iter().map(scheduled_view).collect(),
    }))
}

/// The person's snoozed conversations, and those back from snooze this week
/// (Back From Snooze, D21).
#[utoipa::path(
    get,
    path = "/mail/snoozed",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Snoozed mail", body = SnoozedListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 429, description = "`rate_limited`: counted as a mail action", body = ApiError),
    )
)]
pub async fn list_snoozed(mail: MailAccess) -> ApiResult<Json<SnoozedListView>> {
    // Several reads per item: counted like a change (L9).
    mail.count_action()?;
    let on = switch_on(&mail).await?;
    let items = mail
        .mail()
        .snoozed_items()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(SnoozedListView {
        items: items.iter().map(snoozed_view).collect(),
        paused_by_administrator: !on,
    }))
}

/// Snooze (D19 to D27): moves the selected mail of the folder to the
/// account's Snoozed folder until `wakeAt`. Not in Drafts, Sent, Trash,
/// Junk or Snoozed (D23). Nothing is deleted.
#[utoipa::path(
    post,
    path = "/mail/folders/{folderId}/snooze",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("folderId" = String, Path, description = "The folder the messages are in")),
    request_body = SnoozeRequest,
    responses(
        (status = 200, description = "Snoozed", body = SnoozeReportView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`, `csrf_rejected`, or `method_disabled` (D31)", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours, or a message or conversation not in it", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `wakeAt` `out_of_range`, `folderId` `not_allowed`, `snoozedFolder` `required` (no Snoozed folder yet: make or choose one first), `messageIds`; `mail_action_refused`; `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn snooze(
    mail: MailAccess,
    Path(folder): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SnoozeReportView>> {
    mail.count_action()?;
    let (folder_id, account) = own_folder(&mail, &folder).await?;
    let body: SnoozeRequest = small(&headers, &body)?;
    if !switch_on(&mail).await? {
        return Err(paused_by_administrator());
    }
    let limits = mail.limits();
    let selection = selection(
        folder_id,
        &body.message_ids,
        &body.conversation_ids,
        limits.max_action_messages,
    )?;
    let _slot = mail.begin_action()?;
    let report = match mail
        .mail()
        .snooze_messages(selection, body.wake_at, body.time_zone, mail.host_scope())
        .await
    {
        Ok(r) => r,
        Err(e) if e.code == MailCode::InvalidInput || e.message.contains("At most 100") => {
            return Err(later_error(&e, "wakeAt"));
        }
        Err(e) => return Err(action_error(&mail, account, &e).await),
    };
    mail.audit_mail(
        "mail.snoozed",
        serde_json::json!({
            "account": account.0,
            "conversations": report.snoozed.len(),
            "failed": report.failed.len(),
        }),
    )
    .await?;
    Ok(Json(SnoozeReportView {
        snoozed: report.snoozed.iter().map(snoozed_view).collect(),
        failed: report.failed.iter().map(|m| m.0.to_string()).collect(),
    }))
}

/// Wake Now (D29): brings the snoozed mail back to its folder at once,
/// unread.
#[utoipa::path(
    post,
    path = "/mail/snoozed/{snoozeId}/wake",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("snoozeId" = String, Path, description = "Snooze id")),
    responses(
        (status = 200, description = "Woken", body = WakeReportView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such snoozed mail of yours", body = ApiError),
        (status = 422, description = "`mail_action_refused`, `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn wake(mail: MailAccess, Path(id): Path<String>) -> ApiResult<Json<WakeReportView>> {
    mail.count_action()?;
    let id = item_id(&id)?;
    let _slot = mail.begin_action()?;
    match mail.mail().wake_snoozed(id).await {
        Ok(w) => Ok(Json(wake_view(&w))),
        Err(e) if e.code == MailCode::NotFound => Err(not_found()),
        Err(e) => {
            // The account of an id that is the person's (found above).
            let account = mail
                .mail()
                .snoozed_items()
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|i| i.id == id))
                .map_or(AccountId(0), |i| i.account_id);
            Err(action_error(&mail, account, &e).await)
        }
    }
}

/// Change Time for snoozed mail (D29).
#[utoipa::path(
    put,
    path = "/mail/snoozed/{snoozeId}/time",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("snoozeId" = String, Path, description = "Snooze id")),
    request_body = SnoozeTimeRequest,
    responses(
        (status = 200, description = "The new time", body = SnoozedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such snoozed mail of yours (also one woken)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `wakeAt` `out_of_range`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn snooze_time(
    mail: MailAccess,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SnoozedView>> {
    mail.count_action()?;
    let id = item_id(&id)?;
    let body: SnoozeTimeRequest = small(&headers, &body)?;
    let item = mail
        .mail()
        .change_snooze_time(id, body.wake_at, body.time_zone)
        .await
        .map_err(|e| later_error(&e, "wakeAt"))?;
    Ok(Json(snoozed_view(&item)))
}

/// The account's Snoozed folder, and one named Snoozed to offer (D19).
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/snoozed-folder",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    responses(
        (status = 200, description = "The Snoozed folder", body = SnoozedFolderView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
    )
)]
pub async fn get_snoozed_folder(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<SnoozedFolderView>> {
    let account = own_account(&mail, &account).await?.id;
    let f = mail
        .mail()
        .snoozed_folder(account)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(folder_view(&f)))
}

/// Create Snoozed Folder or Choose A Folder (D19): only when the person
/// asks.
#[utoipa::path(
    put,
    path = "/mail/accounts/{accountId}/snoozed-folder",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    request_body = SnoozedFolderRequest,
    responses(
        (status = 200, description = "The Snoozed folder", body = SnoozedFolderView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account or folder of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `folderId` (`not_allowed`, `required`); `mail_action_refused`; `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn set_snoozed_folder(
    mail: MailAccess,
    Path(account): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SnoozedFolderView>> {
    mail.count_action()?;
    let account = own_account(&mail, &account).await?.id;
    let body: SnoozedFolderRequest = small(&headers, &body)?;
    let choice = match (body.create, body.folder_id.as_deref()) {
        (true, None) => SnoozedFolderChoice::Create,
        (false, Some(id)) => SnoozedFolderChoice::Choose(FolderId(parse_id(id)?)),
        _ => {
            return Err(field(
                "folderId",
                "required",
                "Give either create or folderId.",
            ))
        }
    };
    let _slot = mail.begin_action()?;
    match mail.mail().set_snoozed_folder(account, choice).await {
        Ok(f) => Ok(Json(folder_view(&f))),
        Err(e) if e.code == MailCode::InvalidInput => Err(field(
            "folderId",
            "not_allowed",
            "Snoozed mail cannot be kept in that folder.",
        )),
        Err(e) => Err(action_error(&mail, account, &e).await),
    }
}
