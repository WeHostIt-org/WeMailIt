//! Changing mail: flags (read, flagged) and moves (to a folder, Archive, Trash,
//! Junk, back to the Inbox). Same access class and guard as reading mail
//! ([`Access::Mail`](super::Access::Mail)): the signed-in person's own mail only,
//! CSRF on every request, recovery and single sign-on sessions refused, and a
//! Mailbox Login session limited to the mail server that checked its password.
//!
//! Every request names one folder (in the path) and messages and/or
//! conversations in it (in the body). A conversation stands for its messages in
//! that folder only. Any id that is not the person's, not in the folder,
//! malformed or unknown gives the same `404 not_found`. The engine changes the
//! mail server first and the stored copy only after the server confirmed it; the
//! answer lists the outcome per message.
//!
//! Nothing here deletes mail permanently: "Delete" moves to Trash, and moving
//! from Trash to Trash is refused.
//!
//! Limits: at most `maxActionMessages` messages per request (`GET /mail/limits`,
//! counted after conversations are expanded), at most
//! [`ACTIONS_PER_PERSON`](crate::mail::ACTIONS_PER_PERSON) requests of a person
//! at once and [`ACTIONS_SERVER_WIDE`](crate::mail::ACTIONS_SERVER_WIDE) on the
//! server, and a rate limit per person (`mail_action`, 120 a minute). Neither
//! logs nor audit records name a message, a subject or a folder.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{extract::Path, http::StatusCode, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::{
    AccountId, ActionOutcome, ActionReport, ActionSelection, ConversationId, ErrorCode as MailCode,
    FlagChange, FolderId, MailError, MessageId, MoveTarget,
};

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, not_found, parse_id, MailAccess};

/// Most ids of each kind in one request (the engine's message cap applies on
/// top, after conversations are expanded).
pub const MAX_ACTION_IDS: usize = 1000;

/// The body of `POST /mail/folders/{folderId}/flags`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlagsRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<String>,
    /// Conversations with messages in the folder: their messages **in this
    /// folder** change, copies in other folders do not.
    #[serde(default)]
    pub conversation_ids: Vec<String>,
    /// `true` marks read (`\Seen`), `false` unread; absent leaves it.
    #[serde(default)]
    pub seen: Option<bool>,
    /// `true` flags (`\Flagged`), `false` unflags; absent leaves it.
    #[serde(default)]
    pub flagged: Option<bool>,
}

/// A folder chosen by its purpose.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveRole {
    /// The Inbox ("Not Junk" from the Junk folder; "move back" from Trash).
    Inbox,
    /// The Archive folder (`422` when the account has none).
    Archive,
    /// Trash ("Delete"; nothing is deleted permanently).
    Trash,
    /// Junk ("Mark as Junk").
    Junk,
}

/// The body of `POST /mail/folders/{folderId}/move`. Give exactly one of
/// `target` and `targetFolderId`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<String>,
    /// Conversations with messages in the folder (only those messages move).
    #[serde(default)]
    pub conversation_ids: Vec<String>,
    /// Where to: a folder by its purpose.
    #[serde(default)]
    pub target: Option<MoveRole>,
    /// Where to: a folder of the same account, by id.
    #[serde(default)]
    pub target_folder_id: Option<String>,
}

/// What happened to one message.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcomeView {
    /// Done; the mail server confirmed it.
    Done,
    /// The message was no longer on the mail server (changed elsewhere); it is
    /// gone from the list too.
    Gone,
    /// The mail server did not carry out the change for this message.
    Failed,
    /// Moving on a server without `MOVE`: copied to the target but still in this
    /// folder as well (not marked deleted).
    CopiedNotRemoved,
    /// Like `copied_not_removed`, but the message in this folder may still be
    /// marked deleted on the mail server (removing the mark failed): another
    /// mail program that expunges the folder would remove it. The copy stays.
    CopiedMarkedDeleted,
    /// The move was cut off (connection lost, time limit) or refused part-way,
    /// and whether this message moved is not known: it is in this folder or the
    /// target (or both). Both folders are checked in full at their next sync.
    Unknown,
}

/// The outcome for one message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionResultView {
    /// The message (named, or found through its conversation).
    pub message_id: String,
    /// What happened.
    pub outcome: ActionOutcomeView,
    /// After a move: its id in the target folder, when the mail server reported
    /// it; otherwise it appears there with the next sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to_message_id: Option<String>,
    /// After a flag change: whether the message was read just before it, as the
    /// mail server reported it in the same session (for Undo). Left out for moves
    /// and when the server did not say; then the earlier state is unknown and
    /// Undo leaves the message alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_seen: Option<bool>,
    /// After a flag change: whether the message was flagged just before it, as
    /// the mail server reported it in the same session (for Undo). Left out for
    /// moves and when the server did not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_flagged: Option<bool>,
    /// After a tag change: whether the message had the tag just before it, as
    /// the mail server reported it in the same session (for Undo). Left out
    /// for other actions and when the server did not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_tagged: Option<bool>,
}

/// The outcome of a mail action.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionReportView {
    /// The folder the action worked in.
    pub folder_id: String,
    /// For a move: the folder the messages went to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_folder_id: Option<String>,
    /// How many messages the action changed (`done`).
    pub done: u32,
    /// How many it did not change (`failed`, `copied_not_removed`,
    /// `copied_marked_deleted`). `gone` ones count in none of these.
    pub failed: u32,
    /// How many may or may not have changed (`unknown`).
    pub unknown: u32,
    /// One entry per message.
    pub results: Vec<ActionResultView>,
}

impl ActionReportView {
    pub(super) fn of(report: ActionReport) -> Self {
        let mut done = 0u32;
        let mut failed = 0u32;
        let mut unknown = 0u32;
        let results = report
            .results
            .into_iter()
            .map(|r| {
                let outcome = match r.outcome {
                    ActionOutcome::Done => {
                        done += 1;
                        ActionOutcomeView::Done
                    }
                    ActionOutcome::Gone => ActionOutcomeView::Gone,
                    ActionOutcome::Failed => {
                        failed += 1;
                        ActionOutcomeView::Failed
                    }
                    ActionOutcome::CopiedNotRemoved => {
                        failed += 1;
                        ActionOutcomeView::CopiedNotRemoved
                    }
                    ActionOutcome::CopiedMarkedDeleted => {
                        failed += 1;
                        ActionOutcomeView::CopiedMarkedDeleted
                    }
                    ActionOutcome::Unknown => {
                        unknown += 1;
                        ActionOutcomeView::Unknown
                    }
                };
                ActionResultView {
                    message_id: r.message.0.to_string(),
                    outcome,
                    moved_to_message_id: r.moved_to.map(|m| m.0.to_string()),
                    was_seen: r.before.map(|b| b.seen),
                    was_flagged: r.before.map(|b| b.flagged),
                    was_tagged: r.before.and_then(|b| b.keyword),
                }
            })
            .collect();
        Self {
            folder_id: report.folder.0.to_string(),
            target_folder_id: report.target.map(|t| t.0.to_string()),
            done,
            failed,
            unknown,
            results,
        }
    }
}

fn problem(field: &str, code: &str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

/// The selection of a request in the folder (already found to be the person's):
/// ids parsed (a malformed one is "not found", like a foreign one), counts checked.
pub(super) fn selection(
    folder: FolderId,
    message_ids: &[String],
    conversation_ids: &[String],
    max_messages: usize,
) -> ApiResult<ActionSelection> {
    if message_ids.len() > MAX_ACTION_IDS || conversation_ids.len() > MAX_ACTION_IDS {
        return Err(problem(
            "messageIds",
            "too_many",
            &format!("Choose at most {max_messages} messages at once."),
        ));
    }
    let messages = message_ids
        .iter()
        .map(|m| parse_id(m).map(MessageId))
        .collect::<ApiResult<Vec<_>>>()?;
    let conversations = conversation_ids
        .iter()
        .map(|c| parse_id(c).map(ConversationId))
        .collect::<ApiResult<Vec<_>>>()?;
    if messages.is_empty() && conversations.is_empty() {
        return Err(problem(
            "messageIds",
            "required",
            "Choose at least one message or conversation.",
        ));
    }
    if messages.len() + conversations.len() > max_messages {
        return Err(problem(
            "messageIds",
            "too_many",
            &format!("Choose at most {max_messages} messages at once."),
        ));
    }
    Ok(ActionSelection {
        folder,
        messages,
        conversations,
    })
}

/// The person's folder with this id and its account; a malformed, unknown or
/// someone else's id is "not found". Checked before the body is looked at, like
/// the send route, so every caller without the folder gets the same answer.
pub(super) async fn own_folder(
    mail: &MailAccess,
    folder: &str,
) -> ApiResult<(FolderId, AccountId)> {
    let folder = FolderId(parse_id(folder)?);
    let accounts = mail.mail().accounts().await.map_err(|e| mail_error(&e))?;
    for account in accounts {
        let folders = mail
            .mail()
            .list_folders(account.id)
            .await
            .map_err(|e| mail_error(&e))?;
        if folders.iter().any(|f| f.id == folder) {
            return Ok((folder, account.id));
        }
    }
    Err(not_found())
}

/// Maps an engine error of a mail action to the answer.
pub(super) async fn action_error(
    mail: &MailAccess,
    account: AccountId,
    err: &MailError,
) -> AppError {
    if let Some(answer) = super::mail::scheduled_sending(err) {
        return answer;
    }
    match err.code {
        MailCode::AuthenticationFailed => mail.password_rejected(account, err).await,
        // Engine texts only (no server or message data): safe to show.
        MailCode::InvalidInput => {
            let field = match err.field {
                Some("target") => "target",
                Some("change") => "seen",
                Some("folder") => "folderId",
                _ => "messageIds",
            };
            problem(field, "invalid", &err.message)
        }
        MailCode::Refused => AppError::Api {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: ApiError {
                code: ErrorCode::MailActionRefused,
                message: err.message.clone(),
                fields: None,
                retry_after_seconds: None,
            },
        },
        _ => mail_error(err),
    }
}

/// Marks messages read or unread, flagged or not, on the mail server, then in
/// the stored copy. Only the named flags change: a flag another program changes
/// at the same time is kept; for the same flag the later change wins.
///
/// The web app marks a conversation read after it was open for about a
/// second, with this route; opening a message alone never marks it read.
#[utoipa::path(
    post,
    path = "/mail/folders/{folderId}/flags",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("folderId" = String, Path, description = "The folder the messages are in")),
    request_body = FlagsRequest,
    responses(
        (status = 200, description = "Outcome per message", body = ActionReportView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours, or a message or conversation that is not in it", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed` (no messages, too many, nothing to change, a folder that cannot hold messages), `mail_action_refused` (read-only folder, no permission) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy` (other changes of yours, or too many on the server, are still running; or a sync of the account keeps running)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn set_flags(
    mail: MailAccess,
    Path(folder): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<ActionReportView>> {
    // Counted first, so probing folder ids or bodies costs from the same budget.
    mail.count_action()?;
    let (folder_id, account) = own_folder(&mail, &folder).await?;
    super::extract::require_json(&headers)?;
    let body: FlagsRequest = super::extract::parse_json(&body)?;
    let limits = mail.limits();
    let selection = selection(
        folder_id,
        &body.message_ids,
        &body.conversation_ids,
        limits.max_action_messages,
    )?;
    if body.seen.is_none() && body.flagged.is_none() {
        return Err(problem(
            "seen",
            "required",
            "Say what to change: seen or flagged.",
        ));
    }

    let _slot = mail.begin_action()?;
    let change = FlagChange {
        seen: body.seen,
        flagged: body.flagged,
    };
    match mail.mail().set_flags(selection, change).await {
        Ok(report) => Ok(Json(ActionReportView::of(report))),
        Err(e) => Err(action_error(&mail, account, &e).await),
    }
}

/// Moves messages to another folder of the same account: Archive, Trash
/// ("Delete" — nothing is deleted permanently), Junk, back to the Inbox ("Not
/// Junk", or out of Trash), or any folder by id. The mail server's `MOVE` is
/// used when it has it; otherwise copy, mark deleted and expunge exactly these
/// messages (`UIDPLUS`); a server with neither is refused before anything
/// changes (`mail_action_refused`).
#[utoipa::path(
    post,
    path = "/mail/folders/{folderId}/move",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("folderId" = String, Path, description = "The folder the messages are in")),
    request_body = MoveRequest,
    responses(
        (status = 200, description = "Outcome per message", body = ActionReportView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours (also the target), or a message or conversation that is not in it", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed` (no messages, too many, no or two targets, no Archive folder, a target in another account, the same folder — including Trash to Trash), `mail_action_refused` (read-only folder, no permission, a server that cannot move safely) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn move_messages(
    mail: MailAccess,
    Path(folder): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<ActionReportView>> {
    // Counted first, so probing folder ids or bodies costs from the same budget.
    mail.count_action()?;
    let (folder_id, account) = own_folder(&mail, &folder).await?;
    super::extract::require_json(&headers)?;
    let body: MoveRequest = super::extract::parse_json(&body)?;
    let limits = mail.limits();
    let selection = selection(
        folder_id,
        &body.message_ids,
        &body.conversation_ids,
        limits.max_action_messages,
    )?;
    let target = match (body.target, body.target_folder_id.as_deref()) {
        (Some(role), None) => match role {
            MoveRole::Inbox => MoveTarget::Inbox,
            MoveRole::Archive => MoveTarget::Archive,
            MoveRole::Trash => MoveTarget::Trash,
            MoveRole::Junk => MoveTarget::Junk,
        },
        (None, Some(id)) => MoveTarget::Folder(FolderId(parse_id(id)?)),
        _ => {
            return Err(problem(
                "target",
                "required",
                "Give either target or targetFolderId.",
            ))
        }
    };

    let _slot = mail.begin_action()?;
    match mail.mail().move_messages(selection, target).await {
        Ok(report) => Ok(Json(ActionReportView::of(report))),
        Err(e) => Err(action_error(&mail, account, &e).await),
    }
}
