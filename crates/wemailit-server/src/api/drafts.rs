//! Drafts saved on the server (round one): the account's Drafts folder
//! (`GET`/`POST /mail/accounts/{accountId}/drafts-folder`), saving a draft
//! (`POST /mail/accounts/{accountId}/drafts`) and opening a saved draft in
//! the composer (`GET /mail/messages/{messageId}/draft`). Sending a saved
//! draft is `POST /mail/accounts/{accountId}/send` with `draft`.
//!
//! Round two: keeping one copy of a draft that changed elsewhere (`POST
//! /mail/messages/{messageId}/draft/choose`; the copy not kept goes to Trash,
//! fenced right before the move) and Save To Sent for a draft kept as the
//! person's copy of a sent message (`POST
//! /mail/messages/{messageId}/draft/save-to-sent`; the draft leaves Drafts
//! only once the copy is in Sent). Both count towards `mail_drafts` and hold
//! a mail-change slot.
//!
//! # How a draft is saved
//!
//! The engine ([`wemailit_core::OwnerHandle::save_draft`]) stores the draft in
//! the account's Drafts folder with IMAP `APPEND`, marked `\Draft \Seen` and
//! carrying WeMailIt's own draft id. The new copy is always stored first and
//! its id known; then only the copy it continues (`savedCopyId`, its direct
//! predecessor) goes (`REPLACE` where offered, else removed only when it is
//! verified to be WeMailIt's own copy of this draft, with `UID EXPUNGE` of
//! that one message; without `UIDPLUS` it is moved to Trash, or kept and no
//! longer listed). Any other copy of the draft (changed in another tab,
//! browser or device) is kept, and this one is saved as a new draft (`note`
//! `newer_copy_elsewhere`, `otherCopyId`). A `savedCopyId` that is gone is
//! not an error: nothing is removed and the draft is saved again (`note`
//! `removed_elsewhere`). Sending removes the draft only after the copy in
//! Sent was saved. These are the only two permanent removals; see the
//! engine's `drafts` module for how they are fenced.
//!
//! # A missing Drafts folder
//!
//! A save to an account without a Drafts folder answers `409
//! drafts_folder_missing` and saves nothing. The client asks the person once:
//! Create Drafts Folder (`action` `create`) or Choose A Folder (`action`
//! `choose`). No folder is ever made without being asked.
//!
//! # Access and limits
//!
//! The mail access class, CSRF on `POST`. Every save and Drafts folder change
//! counts towards the person's `mail_drafts` limit (120 per 10 minutes), and
//! every Drafts folder read and draft opened towards `mail_drafts_read` (600
//! per 10 minutes), before any id or the body is looked at. A save holds one
//! of the person's two mail-change slots (`429 mail_busy` otherwise) while its
//! body is read and the draft stored. The draft limits are the sending limits
//! (`GET /mail/limits`), except that no recipient is needed; the request body
//! may be as large as a send's (`maxRequestBytes`). One save per draft runs at
//! a time. A draft larger than 5 MB (with its kept and forwarded files) is
//! saved automatically at most every two minutes (`429 mail_busy` with the
//! real `retryAfterSeconds`); a save the person asked for (`manual`) is never
//! refused for that, but comes at most once every 10 seconds per draft
//! (`429 mail_busy` with the real wait), so a client cannot upload a large
//! draft continuously.
//!
//! An account, folder, draft or message that is not the person's (or that this
//! session may not open) is answered exactly like a missing one.
//!
//! # What is never returned or logged
//!
//! A save answers ids, times and file metadata only: never the subject, text,
//! HTML or addresses. Opening a draft returns its content to its owner only.
//! Nothing of a draft's content is logged.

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
use wemailit_core::{
    AccountId, DraftNote, DraftSaved, DraftsFolder, DraftsFolderChoice, EngineLimits,
    ErrorCode as MailCode, FolderId, MailError, MessageId, OldCopy, OpenedDraft, OpenedLinkKind,
    DRAFTS_FOLDER_FIELD, DRAFT_MANUAL_PACE_FIELD, DRAFT_PACE_FIELD, KEPT_FILES_FIELD,
    MAILBOX_FULL_FIELD, SAVED_COPY_FIELD,
};

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{parse_json, payload_too_large, require_json};
use super::mail::{
    addresses, attachment_view, folder_view, mail_error, not_found, parse_id, MailAccess,
    MailAddressView, MailAttachmentView, MailFolderView,
};
use super::send::{
    content_length, kept_attachments_schema, kept_refused, mail_busy, mail_busy_for,
    max_request_bytes, prepare_fields, read_body, resolve_link, saved_copy_id, AddressInput,
    AttachmentInput, DraftFields, DraftLinkKind, LinkInput,
};
use crate::settings::Errors;

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

/// The account's Drafts folder.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftsFolderView {
    /// The account.
    pub account_id: String,
    /// The folder drafts are saved in; `null`: the account has none (ask the
    /// person to create or choose one).
    pub folder: Option<MailFolderView>,
    /// Whether the person chose it (rather than WeMailIt finding it).
    pub chosen: bool,
}

impl From<DraftsFolder> for DraftsFolderView {
    fn from(f: DraftsFolder) -> Self {
        Self {
            account_id: f.account_id.0.to_string(),
            folder: f.folder.map(folder_view),
            chosen: f.chosen,
        }
    }
}

/// What to do about the Drafts folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftsFolderAction {
    /// Make a folder "Drafts" on the mail server (marked as the Drafts folder
    /// where the server allows it) and save drafts there. Nothing is made
    /// when the account already has a Drafts folder.
    Create,
    /// Save drafts in `folderId`, a folder of this account with no special
    /// use (not Inbox, Sent, Trash, Junk, Archive or a virtual folder).
    Choose,
}

/// The body of `POST /mail/accounts/{accountId}/drafts-folder`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftsFolderRequest {
    /// Create or choose.
    pub action: DraftsFolderAction,
    /// The folder, with `choose`.
    #[serde(default)]
    pub folder_id: Option<String>,
}

/// The body of `POST /mail/accounts/{accountId}/drafts`. The same fields as
/// a send, with no idempotency key and no recipient required.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraftRequest {
    /// The draft's id from the last save (`draftId`); left out for a draft
    /// not saved before. 32 lowercase hexadecimal characters.
    #[serde(default)]
    pub draft_id: Option<String>,
    /// The saved copy this save continues, its direct predecessor
    /// (`messageId` of the last save, or the message opened with `GET
    /// /mail/messages/{messageId}/draft`). Only this copy is ever removed. It
    /// may be in another account's Drafts folder when the person changed
    /// From: it is then removed from there, unless the draft changed there
    /// too. A copy that is gone, or is not a draft of yours, removes nothing:
    /// the draft is saved all the same (`note` `removed_elsewhere`), unless
    /// files of it are kept (`422`, `keptAttachments[i]` `kept_file_missing`).
    #[serde(default)]
    pub saved_copy_id: Option<String>,
    /// Whether the person asked for this save (Ctrl+S, closing the composer,
    /// leaving the page): never refused for the pace of large drafts. Left
    /// out or `false` for an automatic save.
    #[serde(default)]
    pub manual: bool,
    /// Files of the saved copy to keep, by their `index` in it (from the last
    /// save's `attachments`). Only with `savedCopyId`.
    #[serde(default)]
    #[schema(schema_with = kept_attachments_schema)]
    pub kept_attachments: Vec<u32>,
    /// Pictures in the text of the saved copy to keep, by their `index` in
    /// it (the last save's `attachments` entry with the picture's
    /// `contentId`). Only with `savedCopyId`. The server takes them from the
    /// copy itself, so a picture is uploaded once.
    #[serde(default)]
    pub kept_pictures: Vec<super::send::KeptPictureInput>,
    /// Pictures put in the text since the last save, with their bytes (as
    /// in a send).
    #[serde(default)]
    pub pictures: Vec<super::send::PictureInput>,
    /// The sender. Only the account's own address is allowed.
    #[serde(default)]
    pub from: Option<AddressInput>,
    /// To.
    #[serde(default)]
    pub to: Vec<AddressInput>,
    /// Cc.
    #[serde(default)]
    pub cc: Vec<AddressInput>,
    /// Bcc: kept in the saved draft (only the person sees it), never sent in
    /// a header.
    #[serde(default)]
    pub bcc: Vec<AddressInput>,
    /// Subject (at most 998 characters, no line breaks).
    #[serde(default)]
    pub subject: String,
    /// The plain text.
    #[serde(default)]
    pub text: String,
    /// The HTML alternative, if any.
    #[serde(default)]
    pub html: Option<String>,
    /// New files, as in a send. Saved files are kept with `keptAttachments`
    /// instead of being sent again.
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    /// The message this draft replies to or forwards. Kept in the draft's
    /// standard headers (`In-Reply-To` and `References`; a forward also in
    /// `X-Forwarded-Message-Id`).
    #[serde(default)]
    pub link: Option<LinkInput>,
    /// Files of the forwarded original to copy into the draft, by `index`.
    /// Only on a forward's first save (later saves keep them with
    /// `keptAttachments`).
    #[serde(default)]
    #[schema(schema_with = super::send::forward_attachments_schema)]
    pub forward_attachments: Vec<u32>,
}

/// Something to tell the person about a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftNoteView {
    /// The draft was changed elsewhere (another tab, browser or device) since
    /// `savedCopyId` was saved. Both are kept in Drafts; this one was saved
    /// as a new draft (`draftId` is new; `otherCopyId` names the other copy),
    /// except after a From change, where the draft keeps its id.
    NewerCopyElsewhere,
    /// The saved copy is gone from the mail server (sent or deleted
    /// elsewhere), or was not found. Nothing was removed; the draft was saved
    /// again.
    RemovedElsewhere,
}

/// What became of the copy a save replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OldCopyView {
    /// There was none (a first save).
    None,
    /// Replaced in one step.
    Replaced,
    /// Removed after the new copy was saved.
    Removed,
    /// Moved to Trash: a draft of another program, or a server that cannot
    /// remove one message safely.
    MovedToTrash,
    /// Still there: the mail server could not remove it safely (it is no
    /// longer listed), or it was changed elsewhere (both are listed).
    Kept,
    /// Being removed; tried again at the next sync.
    Pending,
}

/// A saved draft.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftSavedView {
    /// The draft's id: send it with the next save.
    pub draft_id: String,
    /// The saved revision, from 1.
    pub revision: u32,
    /// The Drafts folder it was saved in.
    pub folder_id: String,
    /// The saved copy: send it as `savedCopyId` next time (and as
    /// `draft.messageId` when sending). Always given: a save whose copy
    /// cannot be named fails, and removes nothing.
    pub message_id: String,
    /// When it was saved (Unix seconds).
    pub saved_at: i64,
    /// Something to tell the person, if anything.
    pub note: Option<DraftNoteView>,
    /// With `newer_copy_elsewhere`: the other copy, kept in Drafts, when it
    /// is stored here.
    pub other_copy_id: Option<String>,
    /// What became of the copy this one replaced.
    pub old_copy: OldCopyView,
    /// The saved copy's files, by index: keep them next time with
    /// `keptAttachments`.
    pub attachments: Vec<MailAttachmentView>,
}

impl From<DraftSaved> for DraftSavedView {
    fn from(s: DraftSaved) -> Self {
        Self {
            draft_id: s.draft_id,
            revision: s.revision,
            folder_id: s.folder_id.0.to_string(),
            message_id: s.message_id.0.to_string(),
            other_copy_id: s.other_copy.map(|m| m.0.to_string()),
            saved_at: s.saved_at,
            note: s.note.map(|n| match n {
                DraftNote::RemovedElsewhere => DraftNoteView::RemovedElsewhere,
                // `NewerCopyElsewhere`, and any later note, read as the
                // careful one.
                _ => DraftNoteView::NewerCopyElsewhere,
            }),
            old_copy: match s.old_copy {
                OldCopy::None => OldCopyView::None,
                OldCopy::Replaced => OldCopyView::Replaced,
                OldCopy::Removed => OldCopyView::Removed,
                OldCopy::MovedToTrash => OldCopyView::MovedToTrash,
                OldCopy::Pending => OldCopyView::Pending,
                _ => OldCopyView::Kept,
            },
            attachments: s.attachments.into_iter().map(attachment_view).collect(),
        }
    }
}

/// The message a reopened draft replies to or forwards.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenedLinkView {
    /// Reply or forward.
    pub kind: OpenedLinkKindView,
    /// The original, when it is stored in the draft's account: send it as
    /// `link.messageId`. `null`: not stored here (the draft is still sent,
    /// without the link).
    pub message_id: Option<String>,
}

/// See [`OpenedLinkView::kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenedLinkKindView {
    /// A reply.
    Reply,
    /// A forward.
    Forward,
}

/// A saved draft, read back for the composer.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenedDraftView {
    /// The draft message (send it as `savedCopyId`).
    pub message_id: String,
    /// Its account (the From of the composer).
    pub account_id: String,
    /// Its WeMailIt draft id; `null` for a draft of another program (saving
    /// it here gives it one, and moves the old copy to Trash).
    pub draft_id: Option<String>,
    /// Its revision, with the id.
    pub revision: Option<u32>,
    /// To.
    pub to: Vec<MailAddressView>,
    /// Cc.
    pub cc: Vec<MailAddressView>,
    /// Bcc.
    pub bcc: Vec<MailAddressView>,
    /// Subject.
    pub subject: String,
    /// The text.
    pub text: String,
    /// The HTML as stored, **not sanitised**: load it only through the
    /// composer's own paste filter, never as a page. `null` when there is none
    /// or it is larger than `maxMessageBytes`.
    pub html: Option<String>,
    /// Its files, by index (keep them with `keptAttachments`).
    pub attachments: Vec<MailAttachmentView>,
    /// The original it replies to or forwards.
    pub link: Option<OpenedLinkView>,
    /// `false` for an encrypted or signed draft WeMailIt cannot rebuild: it
    /// opens to read only.
    pub editable: bool,
    /// When it was saved, as its date says (Unix seconds); `null` when it has
    /// none.
    pub saved_at: Option<i64>,
}

impl From<OpenedDraft> for OpenedDraftView {
    fn from(d: OpenedDraft) -> Self {
        Self {
            message_id: d.message.0.to_string(),
            account_id: d.account_id.0.to_string(),
            draft_id: d.draft_id,
            revision: d.revision,
            to: addresses(&d.to),
            cc: addresses(&d.cc),
            bcc: addresses(&d.bcc),
            subject: d.subject,
            text: d.text,
            html: d.html,
            attachments: d.attachments.into_iter().map(attachment_view).collect(),
            link: d.link.map(|l| OpenedLinkView {
                kind: match l.kind {
                    OpenedLinkKind::Reply => OpenedLinkKindView::Reply,
                    OpenedLinkKind::Forward => OpenedLinkKindView::Forward,
                },
                message_id: l.message.map(|m| m.0.to_string()),
            }),
            editable: d.editable,
            saved_at: d.saved_at,
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// `409 drafts_folder_missing`.
fn drafts_folder_missing() -> AppError {
    AppError::new(
        StatusCode::CONFLICT,
        ErrorCode::DraftsFolderMissing,
        "This account has no Drafts folder. Create one, or choose a folder for drafts.",
    )
}

/// `507 mailbox_full`.
fn mailbox_full() -> AppError {
    AppError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        ErrorCode::MailboxFull,
        "The mailbox is full, so the draft was not saved on the mail server.",
    )
}

fn field(field: &str, code: &str, message: &str) -> AppError {
    let mut e = Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

/// `422 mail_action_refused` with the engine's own wording (WeMailIt text,
/// never the server's).
fn refused(err: &MailError) -> AppError {
    AppError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::MailActionRefused,
        err.message.clone(),
    )
}

/// Maps a failed save. Nothing was saved, and nothing removed.
pub(super) fn save_error(err: &MailError, has_link: bool, limits: &EngineLimits) -> AppError {
    if let Some(answer) = super::mail::scheduled_sending(err) {
        return answer;
    }
    match err.code {
        MailCode::Refused if err.field == Some(DRAFTS_FOLDER_FIELD) => drafts_folder_missing(),
        MailCode::ServerRejected if err.field == Some(MAILBOX_FULL_FIELD) => mailbox_full(),
        MailCode::Refused => refused(err),
        // An automatic save of a large draft, too soon: the real wait.
        MailCode::Busy if err.field == Some(DRAFT_PACE_FIELD) => mail_busy_for(
            "This draft is large, so it is saved automatically at most every two minutes. \
             Save it yourself to save it now.",
            err.retry_after,
        ),
        // A save the person asked for of a large draft, again within ten
        // seconds: the real wait.
        MailCode::Busy if err.field == Some(DRAFT_MANUAL_PACE_FIELD) => mail_busy_for(
            "This draft is large, so saving it yourself works at most every 10 seconds. \
             Try again in a moment.",
            err.retry_after,
        ),
        MailCode::Busy => mail_busy(
            "This draft is being saved, or was saved moments ago. It is saved again shortly.",
        ),
        // A picture in the text the engine refused, by its place.
        _ if err.picture.is_some() => super::send::picture_refused(err, "keptPictures")
            .unwrap_or_else(|| AppError::validation(Vec::new())),
        // Kept files the saved copy no longer has (or a saved copy that is
        // gone while files of it are kept), each by its place.
        _ if matches!(err.field, Some(KEPT_FILES_FIELD | SAVED_COPY_FIELD)) => {
            kept_refused(err, limits, "keptAttachments", "savedCopyId")
        }
        // The link was looked up before; a saved copy that is gone is no
        // error.
        MailCode::NotFound if has_link => field(
            "link.messageId",
            "not_found",
            "The message you are replying to or forwarding was not found.",
        ),
        MailCode::TooLarge if matches!(err.field, Some("draft" | "attachments.data")) => {
            AppError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::MessageTooLarge,
                "The draft is larger than WeMailIt saves.",
            )
        }
        MailCode::InvalidInput => match err.field {
            Some("draft_id") => field("draftId", "invalid", "This is not a WeMailIt draft id."),
            Some("forward_attachments") => field(
                "forwardAttachments",
                "not_found",
                "The original has no such attachment to forward.",
            ),
            _ => field("draft", "invalid", "The draft could not be saved as it is."),
        },
        _ => mail_error(err),
    }
}

/// Maps a failed Drafts folder change.
fn folder_error(err: &MailError) -> AppError {
    match err.code {
        MailCode::NotFound => field("folderId", "not_found", "That folder was not found."),
        MailCode::InvalidInput => field(
            "folderId",
            "not_allowed",
            "Drafts cannot be saved in that folder.",
        ),
        MailCode::Refused => refused(err),
        MailCode::Busy => mail_busy("Your mail is being synced. Wait a moment and try again."),
        _ => mail_error(err),
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Checks the account is one of this session's.
pub(super) async fn own_account(mail: &MailAccess, raw: &str) -> ApiResult<wemailit_core::Account> {
    let id = AccountId(parse_id(raw)?);
    mail.mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(not_found)
}

/// The account's Drafts folder: the one chosen, else the one the mail
/// server marks as Drafts, else one named "Drafts"; `folder` `null` when
/// there is none.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/drafts-folder",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    responses(
        (status = 200, description = "The Drafts folder (or none)", body = DraftsFolderView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn drafts_folder(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<DraftsFolderView>> {
    mail.count_draft_reads()?;
    let id = AccountId(parse_id(&account)?);
    let folder = mail
        .mail()
        .drafts_folder(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(folder.into()))
}

/// Create the Drafts folder, or choose a folder for drafts.
///
/// Asked of the person once, when a save answered `drafts_folder_missing`.
/// `create` makes a folder "Drafts" on the mail server only when the account
/// has no Drafts folder.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/drafts-folder",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    request_body = DraftsFolderRequest,
    responses(
        (status = 200, description = "The Drafts folder now", body = DraftsFolderView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`folderId` `required` with `choose`, `not_found` for a folder that is not this account's, `not_allowed` for Inbox, Sent, Trash, Junk, Archive or a virtual folder), `mail_action_refused` (the mail server did not make the folder, or a folder named Drafts is there with another special use) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`, or `mail_busy` (the account is being synced, or other changes of yours are running)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn set_drafts_folder(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_drafts()?;
    let account = own_account(&mail, &account).await?;
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let bytes = match read_body(
        body,
        super::extract::MAX_BODY_BYTES,
        content_length(&parts.headers),
    )
    .await
    {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let request: DraftsFolderRequest = parse_json(&bytes)?;
    let choice = match (request.action, request.folder_id) {
        (DraftsFolderAction::Create, _) => DraftsFolderChoice::Create,
        (DraftsFolderAction::Choose, Some(raw)) => match parse_id(&raw) {
            Ok(id) => DraftsFolderChoice::Choose(FolderId(id)),
            Err(_) => return Err(field("folderId", "not_found", "That folder was not found.")),
        },
        (DraftsFolderAction::Choose, None) => {
            return Err(field("folderId", "required", "Choose a folder."));
        }
    };
    let _slot = mail.begin_action()?;
    match mail.mail().set_drafts_folder(account.id, choice).await {
        Ok(folder) => Ok(Json(DraftsFolderView::from(folder)).into_response()),
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(mail.password_rejected(account.id, &e).await)
        }
        Err(e) => Err(folder_error(&e)),
    }
}

/// Save a draft in the account's Drafts folder.
///
/// The new copy is stored first; then the copy named by `savedCopyId` is
/// replaced or removed (only WeMailIt's own copy of this draft), or moved to
/// Trash (a draft of another program). The body may be as large as a send's
/// (`maxRequestBytes`). No recipient is needed; the other sending limits
/// apply.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/drafts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    request_body = SaveDraftRequest,
    responses(
        (status = 200, description = "Saved", body = DraftSavedView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 408, description = "The body did not arrive in time (no body)"),
        (status = 409, description = "`drafts_folder_missing`: the account has no Drafts folder; nothing was saved. Create or choose one with `POST /mail/accounts/{accountId}/drafts-folder`", body = ApiError),
        (status = 413, description = "`payload_too_large` or `message_too_large` (over the draft limits; see `fields` as for a send, also `pictures[i]` `too_large` for a picture over `maxPictureBytes` or larger than 16384 pixels a side, `pictures` `too_many` for more than `maxPictures`)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (see `fields`: as for a send, and `draftId` `invalid`, `keptAttachments[i]` `kept_file_missing` for a file the saved copy no longer has (also with `savedCopyId` `not_found` when the saved copy itself is gone), `keptAttachments` `not_allowed` or `duplicate`; for pictures in the text `pictures[i]` `not_allowed` (not PNG, JPEG, GIF or WebP, or a moving WebP), `details_not_removed`, `not_in_text`, `duplicate`, `pictures[i].contentId` `invalid`, `keptPictures[i]` `kept_file_missing`, `not_in_text` or `duplicate`, `pictures` `not_found` (the HTML shows a `cid:…@wemailit` picture the request does not carry, which the save would lose)); nothing was saved or removed, `mail_action_refused` (the Drafts folder is read-only) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`, or `mail_busy` (this draft is being saved, an automatic save of a draft over 5 MB came less than two minutes after the last, or a `manual` one less than 10 seconds after the last manual one, with the real wait in `retryAfterSeconds` and `Retry-After`, or other changes of yours are running). Keep the text and save again later", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
        (status = 507, description = "`mailbox_full`: the mail server refused the draft because the mailbox is full; nothing was saved there", body = ApiError),
    )
)]
pub async fn save_draft(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_drafts()?;
    let account = own_account(&mail, &account).await?;
    let limits = mail.limits();
    let (request, slot): (SaveDraftRequest, _) = match read_save_body(&mail, req).await? {
        Ok(read) => read,
        Err(res) => return Ok(*res),
    };
    let PreparedSave {
        draft,
        has_link,
        draft_id,
        manual,
    } = prepare_save(&mail, &account, request, &limits).await?;
    // In a task of its own holding the slot: a client that goes away does
    // not leave the save half done or free the slot early.
    let task_mail = mail.clone();
    let account_id = account.id;
    let joined = tokio::spawn(async move {
        let _slot = slot;
        task_mail
            .mail()
            .save_draft(account_id, draft_id, draft, manual)
            .await
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("draft save task failed: {e}")))?;
    match joined {
        Ok(saved) => Ok(Json(DraftSavedView::from(saved)).into_response()),
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(mail.password_rejected(account_id, &e).await)
        }
        Err(e) => Err(save_error(&e, has_link, &limits)),
    }
}

/// Reads a JSON body of a draft save (or of a schedule, which holds one),
/// within the size of a draft, holding an action slot. `Ok(Err(_))`: the
/// answer already made (too large).
pub(super) async fn read_save_body<T: serde::de::DeserializeOwned>(
    mail: &MailAccess,
    req: Request,
) -> ApiResult<Result<(T, super::mail::ActionSlot), Box<Response>>> {
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let limits = mail.limits();
    let max_request = max_request_bytes(&limits);
    let declared = content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(max_request).unwrap_or(u64::MAX)) {
        return Err(payload_too_large());
    }
    let slot = mail.begin_action()?;
    let bytes = match read_body(body, max_request, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(Err(res)),
    };
    let request: T = parse_json(&bytes)?;
    Ok(Ok((request, slot)))
}

/// A draft save's request, checked and turned into the engine's draft.
pub(super) struct PreparedSave {
    pub draft: wemailit_core::Draft,
    pub has_link: bool,
    pub draft_id: Option<String>,
    pub manual: bool,
}

/// Checks a draft save's request (as `save_draft` does) for `account`.
pub(super) async fn prepare_save(
    mail: &MailAccess,
    account: &wemailit_core::Account,
    request: SaveDraftRequest,
    limits: &EngineLimits,
) -> ApiResult<PreparedSave> {
    let mut errors = Errors::default();
    let saved_copy = request
        .saved_copy_id
        .as_deref()
        .and_then(|raw| saved_copy_id(&mut errors, "savedCopyId", raw));
    if request.draft_id.as_deref().is_some_and(|id| {
        id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        errors.add("draftId", "invalid", "This is not a WeMailIt draft id.");
    }
    let link = request
        .link
        .as_ref()
        .map(|l| (l.kind, l.message_id.clone()));
    let fields = DraftFields {
        from: request.from,
        to: request.to,
        cc: request.cc,
        bcc: request.bcc,
        subject: request.subject,
        text: request.text,
        html: request.html,
        attachments: request.attachments,
        forwarding: link
            .as_ref()
            .is_some_and(|(k, _)| *k == DraftLinkKind::Forward),
        forward_attachments: request.forward_attachments,
        kept_attachments: request.kept_attachments,
        saved_copy,
        pictures: request.pictures,
        kept_pictures: request.kept_pictures,
    };
    let (mut draft, _) = prepare_fields(fields, account, limits, errors, false)?;
    if let Some((kind, raw)) = link {
        draft.link = Some(resolve_link(mail, account.id, kind, &raw).await?);
    }
    Ok(PreparedSave {
        has_link: draft.link.is_some(),
        draft,
        draft_id: request.draft_id,
        manual: request.manual,
    })
}

/// Open a saved draft in the composer.
///
/// Only a message in its account's Drafts folder opens; any other message
/// answers `404`, like a missing one.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/draft",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "The draft", body = OpenedDraftView),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such draft of yours", body = ApiError),
        (status = 413, description = "`message_too_large`: larger than this server downloads", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn open_draft(
    mail: MailAccess,
    Path(message): Path<String>,
) -> ApiResult<Json<OpenedDraftView>> {
    mail.count_draft_reads()?;
    let id = MessageId(parse_id(&message)?);
    // The single owner-scoped lookup; also tells which account a rejected
    // password belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    match mail.mail().open_draft(id).await {
        Ok(d) => Ok(Json(d.into())),
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(mail.password_rejected(summary.account_id, &e).await)
        }
        Err(e) => Err(mail_error(&e)),
    }
}

// ---------------------------------------------------------------------------
// Round two: choosing a copy, Save To Sent
// ---------------------------------------------------------------------------

/// Which copy to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftKeepView {
    /// Keep My Copy: the other copy goes to Trash.
    Mine,
    /// Use The Other Copy: this copy (`messageId`) goes to Trash.
    Other,
}

/// The body of `POST /mail/messages/{messageId}/draft/choose`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChooseDraftCopyRequest {
    /// This copy's draft id (`draftId` of the save that answered
    /// `newer_copy_elsewhere`).
    pub draft_id: String,
    /// The other copy, as compared (`otherCopyId` of that save).
    pub other_copy_id: String,
    /// Which one to keep.
    pub keep: DraftKeepView,
}

/// What became of a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceOutcomeView {
    /// Done: the copy not kept is in Trash.
    Done,
    /// A copy changed again (or is gone) while the person chose: nothing was
    /// moved. Compare again with `otherCopyId`.
    ChangedAgain,
}

/// A copy moved to Trash by a choice.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrashedCopyView {
    /// The copy, as it was in Drafts.
    pub message_id: String,
    /// The copy in Trash, when the mail server named it: move it back to
    /// Drafts for Undo. `null`: it is found at the next sync of Trash.
    pub trash_message_id: Option<String>,
}

/// The outcome of a choice.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftChosenView {
    /// Done, or changed again.
    pub outcome: ChoiceOutcomeView,
    /// With `done`: the copy kept, in Drafts.
    pub kept_id: Option<String>,
    /// The Drafts folder.
    pub drafts_folder_id: String,
    /// With `done`: the Trash folder.
    pub trash_folder_id: Option<String>,
    /// With `done`: what was moved to Trash, the copy not kept first (then
    /// older copies of the other draft this app saved before it changed).
    pub trashed: Vec<TrashedCopyView>,
    /// With `changed_again`: the other draft's newest copy now (`null`: none
    /// is left in Drafts).
    pub other_copy_id: Option<String>,
}

impl From<wemailit_core::DraftChosen> for DraftChosenView {
    fn from(c: wemailit_core::DraftChosen) -> Self {
        Self {
            outcome: match c.outcome {
                wemailit_core::ChoiceOutcome::Done => ChoiceOutcomeView::Done,
                // Any later outcome reads as the careful one.
                _ => ChoiceOutcomeView::ChangedAgain,
            },
            kept_id: c.kept.map(|m| m.0.to_string()),
            drafts_folder_id: c.drafts_folder.0.to_string(),
            trash_folder_id: c.trash_folder.map(|f| f.0.to_string()),
            trashed: c
                .trashed
                .into_iter()
                .map(|t| TrashedCopyView {
                    message_id: t.message.0.to_string(),
                    trash_message_id: t.in_trash.map(|m| m.0.to_string()),
                })
                .collect(),
            other_copy_id: c.other_copy.map(|m| m.0.to_string()),
        }
    }
}

/// The body of `POST /mail/messages/{messageId}/draft/save-to-sent`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveToSentRequest {
    /// A new key per Save To Sent the person asks for, kept for its retries
    /// (1 to 128 letters, digits, `.`, `_`, `:` or `-`): a repeat answers the
    /// first outcome and never saves a second copy.
    pub idempotency_key: String,
}

/// The outcome of Save To Sent.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SavedToSentView {
    /// The Sent folder.
    pub sent_folder_id: String,
    /// The copy in Sent, when it is stored here already.
    pub sent_message_id: Option<String>,
    /// Sent held the message already (an earlier try got there): nothing was
    /// added.
    pub already_saved: bool,
    /// What became of the draft: `removed`, `removing` (tried again at the
    /// next sync) or `not_removed`.
    pub draft: super::send::DraftRemovalView,
    /// A repeat with the same key: this is the first answer.
    pub replayed: bool,
}

impl From<wemailit_core::SavedToSent> for SavedToSentView {
    fn from(s: wemailit_core::SavedToSent) -> Self {
        Self {
            sent_folder_id: s.sent_folder.0.to_string(),
            sent_message_id: s.sent_message.map(|m| m.0.to_string()),
            already_saved: s.already_saved,
            draft: s.draft.into(),
            replayed: s.replayed,
        }
    }
}

/// Maps a failed choice or Save To Sent. Nothing was moved or saved.
fn round_two_error(err: &MailError, what: &str) -> AppError {
    match err.code {
        // As a save: the account has no Drafts folder (any more).
        MailCode::Refused if err.field == Some(DRAFTS_FOLDER_FIELD) => drafts_folder_missing(),
        MailCode::Refused => refused(err),
        MailCode::ServerRejected if err.field == Some(MAILBOX_FULL_FIELD) => AppError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            ErrorCode::MailboxFull,
            "The mailbox is full, so the copy was not saved in Sent. The draft stays.",
        ),
        MailCode::Busy => mail_busy(what),
        MailCode::InvalidInput => match err.field {
            Some("draft_id") => field("draftId", "invalid", "This is not a WeMailIt draft id."),
            Some("other_copy") => field(
                "otherCopyId",
                "invalid",
                "The other copy must be another message.",
            ),
            _ => field("keep", "invalid", "This choice cannot be made."),
        },
        _ => mail_error(err),
    }
}

/// Reads a small JSON body of a round-two request.
async fn small_body<T: serde::de::DeserializeOwned>(
    req: Request,
) -> ApiResult<Result<T, Response>> {
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let bytes = match read_body(
        body,
        super::extract::MAX_BODY_BYTES,
        content_length(&parts.headers),
    )
    .await
    {
        Ok(b) => b,
        Err(res) => return Ok(Err(*res)),
    };
    Ok(Ok(parse_json(&bytes)?))
}

/// Keep one copy of a draft that changed elsewhere.
///
/// After a save answered `newer_copy_elsewhere`, both copies are in Drafts.
/// Keeping one moves the other to Trash (never removed for good; move it back
/// for Undo), with the older copies of the other draft this app saved before
/// it changed. Right before the move, the mail server is checked: when
/// either copy changed again, or is gone, nothing is moved and the answer is
/// `changed_again` with the other draft's newest copy to compare.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/draft/choose",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "This copy: the `messageId` of the save that answered `newer_copy_elsewhere`")),
    request_body = ChooseDraftCopyRequest,
    responses(
        (status = 200, description = "Done, or changed again (nothing moved; also when the other copy is no longer in this Drafts folder, then with `otherCopyId` `null`)", body = DraftChosenView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: this copy is not one of yours in Drafts saved here as `draftId`", body = ApiError),
        (status = 409, description = "`drafts_folder_missing`: the account no longer has a Drafts folder; nothing was moved", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`draftId` `invalid`, `otherCopyId` `invalid` when it is this copy), `mail_action_refused` (the account has no Trash folder, the mail server cannot move messages safely, the Drafts folder is read-only, or the copies cannot be told apart; both are kept) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (too many draft requests in a short time), or `mail_busy` (this draft is being saved, the account is being synced, or other changes of yours are running)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn choose_draft_copy(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_drafts()?;
    let mine = MessageId(parse_id(&message)?);
    // The single owner-scoped lookup, before the body is read (another
    // person's message answers 404 whatever is sent); also tells which
    // account a rejected password belongs to.
    let summary = mail
        .mail()
        .message(mine)
        .await
        .map_err(|e| mail_error(&e))?;
    let request: ChooseDraftCopyRequest = match small_body(req).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let other = MessageId(parse_id(&request.other_copy_id)?);
    let slot = mail.begin_action()?;
    let choice = wemailit_core::DraftChoice {
        mine,
        draft_id: request.draft_id,
        other,
        keep: match request.keep {
            DraftKeepView::Mine => wemailit_core::DraftKeep::Mine,
            DraftKeepView::Other => wemailit_core::DraftKeep::Other,
        },
    };
    // In a task of its own holding the slot: a client that goes away does
    // not leave the move half done.
    let task_mail = mail.clone();
    let joined = tokio::spawn(async move {
        let _slot = slot;
        task_mail.mail().choose_draft_copy(choice).await
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("draft choice task failed: {e}")))?;
    match joined {
        Ok(chosen) => Ok(Json(DraftChosenView::from(chosen)).into_response()),
        Err(e) if e.code == MailCode::AuthenticationFailed => {
            Err(mail.password_rejected(summary.account_id, &e).await)
        }
        Err(e) => Err(round_two_error(
            &e,
            "This draft is being saved, or your mail is being synced. Try again in a moment.",
        )),
    }
}

/// Save the copy of a sent message in Sent, from its draft.
///
/// For a draft marked "Sent · Kept Here" whose copy in Sent could not be
/// saved (`sentCopyMissing` in the Drafts list): the message exactly as it
/// was sent is added to Sent (unless Sent holds it already), and only then
/// does the draft leave Drafts. When saving fails, the draft stays.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/draft/save-to-sent",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "The draft")),
    request_body = SaveToSentRequest,
    responses(
        (status = 200, description = "In Sent", body = SavedToSentView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such draft of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`idempotencyKey` `invalid`), `mail_action_refused` (nothing is waiting to be saved for this draft, the account has no Sent folder, Sent is read-only, or the mail server refused the copy; the draft stays) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (too many draft requests in a short time), or `mail_busy` (this draft is being saved or saved to Sent, or other changes of yours are running)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
        (status = 507, description = "`mailbox_full`: the mail server refused the copy because the mailbox is full; the draft stays", body = ApiError),
    )
)]
pub async fn save_draft_to_sent(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_drafts()?;
    let id = MessageId(parse_id(&message)?);
    // The owner-scoped lookup first. A draft that is gone may still have
    // been saved to Sent by this person with this key (a retry after a lost
    // answer): the engine answers that from its record, anything else 404,
    // and so does every problem with the body then.
    let summary = match mail.mail().message(id).await {
        Ok(s) => Some(s),
        Err(e) if e.code == MailCode::NotFound => None,
        Err(e) => return Err(mail_error(&e)),
    };
    let request: SaveToSentRequest = match small_body(req).await {
        Ok(Ok(r)) => r,
        _ if summary.is_none() => return Err(not_found()),
        Ok(Err(res)) => return Ok(res),
        Err(e) => return Err(e),
    };
    let Ok(key) = wemailit_core::IdempotencyKey::new(request.idempotency_key) else {
        if summary.is_none() {
            return Err(not_found());
        }
        return Err(field(
            "idempotencyKey",
            "invalid",
            "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.",
        ));
    };
    let slot = mail.begin_action()?;
    let task_mail = mail.clone();
    let joined = tokio::spawn(async move {
        let _slot = slot;
        task_mail.mail().save_draft_to_sent(id, key).await
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!("save to sent task failed: {e}")))?;
    match joined {
        Ok(saved) => Ok(Json(SavedToSentView::from(saved)).into_response()),
        Err(e) if e.code == MailCode::AuthenticationFailed => match summary {
            Some(s) => Err(mail.password_rejected(s.account_id, &e).await),
            None => Err(mail_error(&e)),
        },
        Err(e) => Err(round_two_error(
            &e,
            "This draft is being saved to Sent. Try again in a moment.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wemailit_core::ForwardProblem;

    fn engine(code: MailCode, field: Option<&'static str>) -> MailError {
        MailError {
            code,
            message: "engine text".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
            retry_after: None,
            picture: None,
        }
    }

    #[test]
    fn refused_pictures_are_answered_by_their_place() {
        use wemailit_core::PictureProblem;
        let limits = EngineLimits::default();
        let picture = |kept, place, problem| MailError {
            picture: Some((kept, place, problem)),
            ..engine(MailCode::InvalidInput, Some(wemailit_core::PICTURES_FIELD))
        };
        let (status, code, f) = answer(save_error(
            &picture(false, 1, PictureProblem::DetailsNotRemoved),
            false,
            &limits,
        ));
        assert_eq!((status, code), (422, ErrorCode::ValidationFailed));
        assert_eq!(
            f,
            vec![("pictures[1]".into(), "details_not_removed".into())]
        );
        let (status, code, f) = answer(save_error(
            &picture(true, 0, PictureProblem::NotFound),
            false,
            &limits,
        ));
        assert_eq!((status, code), (422, ErrorCode::ValidationFailed));
        assert_eq!(
            f,
            vec![("keptPictures[0]".into(), "kept_file_missing".into())]
        );
        let (status, code, f) = answer(save_error(
            &picture(false, 0, PictureProblem::TooLarge),
            false,
            &limits,
        ));
        assert_eq!((status, code), (413, ErrorCode::MessageTooLarge));
        assert_eq!(f, vec![("pictures[0]".into(), "too_large".into())]);
    }

    fn answer(e: AppError) -> (u16, ErrorCode, Vec<(String, String)>) {
        match e {
            AppError::Api { status, body } => (
                status.as_u16(),
                body.code,
                body.fields
                    .unwrap_or_default()
                    .into_iter()
                    .map(|f| (f.field, f.code))
                    .collect(),
            ),
            other @ AppError::Internal(_) => panic!("{other:?}"),
        }
    }

    #[test]
    fn save_errors_have_their_own_codes() {
        let limits = EngineLimits::default();
        let save = |e: &MailError, link: bool| answer(save_error(e, link, &limits));
        let (s, c, _) = save(&engine(MailCode::Refused, Some(DRAFTS_FOLDER_FIELD)), false);
        assert_eq!((s, c), (409, ErrorCode::DraftsFolderMissing));
        let (s, c, _) = save(
            &engine(MailCode::ServerRejected, Some(MAILBOX_FULL_FIELD)),
            false,
        );
        assert_eq!((s, c), (507, ErrorCode::MailboxFull));
        let (s, c, _) = save(&engine(MailCode::Busy, None), false);
        assert_eq!((s, c), (429, ErrorCode::MailBusy));
        // Not found is the link's only when there is one; never the saved
        // copy's (a copy that is gone is no error).
        let (s, _, f) = save(&engine(MailCode::NotFound, None), true);
        assert_eq!((s, f[0].0.as_str()), (422, "link.messageId"));
        let (s, c, _) = save(&engine(MailCode::NotFound, None), false);
        assert_eq!((s, c), (404, ErrorCode::NotFound));
        let (s, c, _) = save(&engine(MailCode::TooLarge, Some("draft")), false);
        assert_eq!((s, c), (413, ErrorCode::MessageTooLarge));
        let (s, c, _) = save(&engine(MailCode::Refused, None), false);
        assert_eq!((s, c), (422, ErrorCode::MailActionRefused));
        // Its scheduled send is going out right now (E4): 409, for a save and
        // for every other mail action.
        let sending = engine(
            MailCode::Refused,
            Some(wemailit_core::SCHEDULED_SENDING_FIELD),
        );
        let (s, c, _) = save(&sending, false);
        assert_eq!((s, c), (409, ErrorCode::Conflict));
        let (s, c, _) = answer(crate::api::mail::mail_error(&sending));
        assert_eq!((s, c), (409, ErrorCode::Conflict));
    }

    #[test]
    fn kept_files_are_refused_by_place() {
        let limits = EngineLimits::default();
        let mut missing = engine(MailCode::InvalidInput, Some(KEPT_FILES_FIELD));
        missing.forward = vec![(1, ForwardProblem::NotFound)];
        let (s, c, f) = answer(save_error(&missing, false, &limits));
        assert_eq!((s, c), (422, ErrorCode::ValidationFailed));
        assert_eq!(
            f,
            vec![("keptAttachments[1]".into(), "kept_file_missing".into())]
        );
        // The saved copy itself gone: every kept file, and the copy.
        let mut gone = engine(MailCode::NotFound, Some(SAVED_COPY_FIELD));
        gone.forward = vec![(0, ForwardProblem::NotFound), (1, ForwardProblem::NotFound)];
        let (s, _, f) = answer(save_error(&gone, true, &limits));
        assert_eq!(s, 422);
        assert_eq!(
            f,
            vec![
                ("savedCopyId".into(), "not_found".into()),
                ("keptAttachments[0]".into(), "kept_file_missing".into()),
                ("keptAttachments[1]".into(), "kept_file_missing".into()),
            ]
        );
        let mut big = engine(MailCode::TooLarge, Some(KEPT_FILES_FIELD));
        big.forward = vec![(2, ForwardProblem::TooLarge)];
        let (s, c, f) = answer(save_error(&big, false, &limits));
        assert_eq!((s, c), (413, ErrorCode::MessageTooLarge));
        assert_eq!(f, vec![("keptAttachments[2]".into(), "too_large".into())]);
    }

    #[test]
    fn the_large_draft_pace_answers_the_real_wait() {
        let mut paced = engine(MailCode::Busy, Some(DRAFT_PACE_FIELD));
        paced.retry_after = Some(97);
        match save_error(&paced, false, &EngineLimits::default()) {
            AppError::Api { status, body } => {
                assert_eq!(status.as_u16(), 429);
                assert_eq!(body.code, ErrorCode::MailBusy);
                assert_eq!(body.retry_after_seconds, Some(97));
            }
            other @ AppError::Internal(_) => panic!("{other:?}"),
        }
        // Saves the person asked for have a short pace of their own.
        let mut manual = engine(MailCode::Busy, Some(DRAFT_MANUAL_PACE_FIELD));
        manual.retry_after = Some(7);
        match save_error(&manual, false, &EngineLimits::default()) {
            AppError::Api { status, body } => {
                assert_eq!(status.as_u16(), 429);
                assert_eq!(body.code, ErrorCode::MailBusy);
                assert_eq!(body.retry_after_seconds, Some(7));
                assert!(body.message.contains("10 seconds"), "{}", body.message);
            }
            other @ AppError::Internal(_) => panic!("{other:?}"),
        }
    }

    #[test]
    fn round_two_errors_have_their_own_codes() {
        let map = |e: &MailError| answer(round_two_error(e, "busy"));
        let (s, c, _) = map(&engine(MailCode::Refused, None));
        assert_eq!((s, c), (422, ErrorCode::MailActionRefused));
        // The same answer as a save when the Drafts folder is missing.
        let (s, c, _) = map(&engine(MailCode::Refused, Some(DRAFTS_FOLDER_FIELD)));
        assert_eq!((s, c), (409, ErrorCode::DraftsFolderMissing));
        let (s, c, _) = map(&engine(MailCode::ServerRejected, Some(MAILBOX_FULL_FIELD)));
        assert_eq!((s, c), (507, ErrorCode::MailboxFull));
        let (s, c, _) = map(&engine(MailCode::Busy, None));
        assert_eq!((s, c), (429, ErrorCode::MailBusy));
        let (s, c, _) = map(&engine(MailCode::NotFound, None));
        assert_eq!((s, c), (404, ErrorCode::NotFound));
        let (s, _, f) = map(&engine(MailCode::InvalidInput, Some("draft_id")));
        assert_eq!((s, f[0].0.as_str()), (422, "draftId"));
        let (s, _, f) = map(&engine(MailCode::InvalidInput, Some("other_copy")));
        assert_eq!((s, f[0].0.as_str()), (422, "otherCopyId"));
    }

    #[test]
    fn a_choice_and_save_to_sent_answer_ids_only() {
        let view = DraftChosenView::from(wemailit_core::DraftChosen {
            outcome: wemailit_core::ChoiceOutcome::Done,
            kept: Some(MessageId(9)),
            drafts_folder: FolderId(3),
            trash_folder: Some(FolderId(4)),
            trashed: vec![wemailit_core::TrashedCopy {
                message: MessageId(8),
                in_trash: Some(MessageId(20)),
            }],
            other_copy: None,
        });
        assert_eq!(
            serde_json::to_value(view).unwrap(),
            serde_json::json!({
                "outcome": "done",
                "keptId": "9",
                "draftsFolderId": "3",
                "trashFolderId": "4",
                "trashed": [{"messageId": "8", "trashMessageId": "20"}],
                "otherCopyId": null
            })
        );
        let view = SavedToSentView::from(wemailit_core::SavedToSent {
            sent_folder: FolderId(5),
            sent_message: Some(MessageId(30)),
            already_saved: false,
            draft: wemailit_core::DraftRemoval::Removed,
            replayed: true,
        });
        assert_eq!(
            serde_json::to_value(view).unwrap(),
            serde_json::json!({
                "sentFolderId": "5",
                "sentMessageId": "30",
                "alreadySaved": false,
                "draft": "removed",
                "replayed": true
            })
        );
    }

    #[test]
    fn a_save_answers_no_content() {
        let view = DraftSavedView::from(DraftSaved {
            draft_id: "0123456789abcdef0123456789abcdef".into(),
            revision: 2,
            folder_id: FolderId(7),
            message_id: MessageId(9),
            saved_at: 100,
            note: Some(DraftNote::NewerCopyElsewhere),
            other_copy: Some(MessageId(8)),
            old_copy: OldCopy::None,
            attachments: Vec::new(),
        });
        assert_eq!(
            serde_json::to_value(view).unwrap(),
            serde_json::json!({
                "draftId": "0123456789abcdef0123456789abcdef",
                "revision": 2,
                "folderId": "7",
                "messageId": "9",
                "savedAt": 100,
                "note": "newer_copy_elsewhere",
                "otherCopyId": "8",
                "oldCopy": "none",
                "attachments": []
            })
        );
    }
}
