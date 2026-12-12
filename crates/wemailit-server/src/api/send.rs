//! Sending mail: `POST /mail/accounts/{accountId}/send`, the draft limits
//! (`GET /mail/limits`) and Sent-copy outcomes
//! (`GET /mail/accounts/{accountId}/sent-copies/{idempotencyKey}`).
//!
//! These routes have the mail access class
//! ([`Access::Mail`](super::Access::Mail)): a signed-in, non-recovery session,
//! CSRF on `POST`, and handlers that get only the person's
//! [`MailAccess`]. A person can only send from their own accounts, and only as
//! the account's own address.
//!
//! The guard's scope rules ([`super::mail::MailScope`]) apply to sending exactly as
//! to reading, because every step goes through the session's restricted engine
//! handle: a Mailbox Login session sends only from accounts at the IMAP server that
//! checked its password (any other account, its Sent-copy outcomes and a reply or
//! forward link to one of its messages answer exactly like a missing id), a
//! single sign-on or recovery session gets `403`. An account whose trust was
//! withdrawn (the administrator changed the Mail Server or the server that checks
//! Mailbox Login passwords) has no stored password any more: a send from it
//! answers `422 mail_authentication_failed` before the body is read or any server
//! is contacted (and its old servers are no longer in the connect policy anyway).
//!
//! # SMTP sign-in rejections
//!
//! Only an SMTP `535` counts as a rejected sign-in (`422 send_sign_in_rejected`);
//! a temporary failure (`454`, other `4xx`, a broken connection) is
//! `mail_server_unavailable` or `mail_server_timeout`. Neither deletes the stored
//! password or ends sessions: the stored password is the IMAP one (checked by
//! sign-in and sync, which handle its rejection with the password-version guard),
//! and a mail server may require a different or extra permission for submission,
//! so a refused SMTP sign-in alone is not proof that the password is wrong.
//!
//! # Limits
//!
//! - **Draft limits** are the engine's ([`wemailit_core::EngineLimits`]): at most
//!   `max_recipients` recipients (To, Cc and Bcc together), `max_attachments`
//!   attachments, `max_attachment_size` bytes per attachment, and
//!   `max_draft_size` bytes for subject, text, HTML and decoded attachments
//!   together. `GET /mail/limits` reports them, so the web client never
//!   hard-codes them.
//! - **Request body**: this route alone accepts bodies above the API's 64 KiB, up
//!   to `maxRequestBytes` = 2 × `max_draft_size` + 1 MiB (51 MiB by default).
//!   Attachments travel as base64 (4/3 of their size) and JSON escaping at most
//!   doubles text that has no control characters other than line breaks and
//!   tabs, so every draft within the draft limits fits. A declared
//!   `Content-Length` above it is refused before anything is read; the body is
//!   read with a hard cap of that size (`413 payload_too_large`) and must arrive
//!   within 15 seconds plus one second per 128 KiB (`408`). Nothing is streamed
//!   to disk.
//! - **Concurrency**: one send request at a time per person, and at most
//!   [`MailOptions::send_concurrency`](crate::mail::MailOptions::send_concurrency)
//!   (4) server-wide; others get `429 mail_busy` before their body is read. With
//!   the defaults at most 4 × 51 MiB of request bodies are held at once (about
//!   twice that while they are decoded).
//! - **Rate limits** per person ([`crate::throttle::Policies`]): 20 messages per
//!   10 minutes and 200 recipients per hour (`429 rate_limited`). They are
//!   checked after the body is parsed and validated, before the link is looked
//!   up and before the engine touches the original of a forward, and counted
//!   only for a message that went out or whose outcome is unknown. A repeat of
//!   a send with a known idempotency key is never refused by them (see below).
//! - **Time**: the request may take up to
//!   [`crate::serve::SEND_REQUEST_TIMEOUT`] (10 minutes); every other request
//!   keeps the 30-second limit.
//!
//! # Idempotency
//!
//! The client generates an idempotency key when the person presses Send and
//! reuses it only for automatic retries of that press. The engine never sends
//! twice with one key (within its 24-hour retention): a repeat returns the first
//! send's report with `replayed: true`, `429 mail_busy` while the first is still
//! being sent, or `502 send_outcome_unknown` again.
//!
//! The key is looked up first, right after the request is validated: for a key
//! this server answered or the engine has recorded
//! ([`wemailit_core::OwnerHandle::send_key_recorded`]) neither the rate limits
//! nor the link nor the original's attachments are checked again, so a client
//! retrying after a lost answer always learns the outcome, even when the
//! original was moved or deleted meanwhile.
//!
//! # Forwarded attachments
//!
//! `forwardAttachments` names files of the forwarded original by index. Only
//! the engine reads the original (once, from the body cache or downloaded),
//! after the key is claimed: it refuses entries the original does not have as
//! a file (`422`, `forwardAttachments[i]` `not_found`), entries over the
//! attachment limit (`413`, `forwardAttachments[i]` `too_large`) and files
//! that do not fit into the size limit (`413`, `message` `too_large`). Entries
//! named twice are refused here, before anything is looked up (`422`,
//! `forwardAttachments[i]` `duplicate`).
//!
//! # Outcomes
//!
//! - `200`: the message **went out** to at least one recipient; `rejected` lists
//!   those the mail server refused.
//! - `422 recipients_refused`: every recipient was refused; nothing was sent.
//! - `502 send_outcome_unknown`: the connection broke after the whole message was
//!   handed over; it **may have been sent**. The client must not offer to send
//!   it again.
//! - Any other error: nothing was sent.
//!
//! # The Sent copy
//!
//! After a send the engine saves a copy in the Sent folder in the background. The
//! request waits up to
//! [`MailOptions::sent_copy_wait`](crate::mail::MailOptions::sent_copy_wait) (5
//! seconds) for it and reports `saved`, `no_sent_folder` or `failed`, or
//! `pending` if it is not done yet (`unknown` for a repeat whose first send's copy
//! was not recorded). The outcome is kept in memory for an hour (at most 10 000
//! entries, the oldest dropped first) under the person, account and idempotency
//! key, and `GET /mail/accounts/{accountId}/sent-copies/{idempotencyKey}` returns
//! it; after a restart or expiry it answers `404`.
//!
//! # What is never returned
//!
//! No response echoes a submitted value other than recipient addresses in the
//! send report: no subject, text, HTML, file name or attachment content.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    extract::{Path, Request},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::{
    duplicate_places, forward_not_found, forward_refusal, kept_files_refusal, message_over_limit,
    Account, AccountId, Draft, DraftLink, DraftRemoval, EmailAddress, EngineLimits,
    ErrorCode as MailCode, ForwardProblem, ForwardRefusal, IdempotencyKey, MailError, MessageId,
    OutgoingAttachment, SendFieldError, SendReport, SentCopy, KEPT_FILES_FIELD, MESSAGE_TOO_LARGE,
    SAVED_COPY_FIELD,
};

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{parse_json, payload_too_large, require_json, unreadable_body};
use super::mail::{mail_error, not_found, parse_id, MailAccess};
use crate::settings::{Errors, FieldError};

/// Room for JSON syntax and field names in a send request, on top of twice the
/// largest draft.
pub const REQUEST_OVERHEAD_BYTES: usize = 1024 * 1024;

/// How long a Sent-copy outcome is kept, in seconds.
pub const SENT_COPY_TTL: i64 = 60 * 60;

/// Most Sent-copy outcomes kept.
pub const MAX_SENT_COPIES: usize = 10_000;

/// Base time for a send request's body to arrive.
pub const BODY_BASE_DEADLINE: Duration = Duration::from_secs(15);

/// The slowest upload accepted, in bytes per second, on top of
/// [`BODY_BASE_DEADLINE`].
pub const BODY_MIN_RATE: u64 = 128 * 1024;

/// `Retry-After` of `429 mail_busy`, in seconds.
pub const MAIL_BUSY_RETRY_SECONDS: i64 = 5;

/// Longest subject, in characters (the line length limit of RFC 5322).
const MAX_SUBJECT_CHARS: usize = 998;
/// Longest display name, in characters (as the engine).
const MAX_NAME_CHARS: usize = 256;
/// Longest attachment file name, in characters (as the engine).
const MAX_FILENAME_CHARS: usize = 255;

/// The largest send request body accepted for these draft limits.
pub fn max_request_bytes(limits: &EngineLimits) -> usize {
    limits
        .max_draft_size
        .saturating_mul(2)
        .saturating_add(REQUEST_OVERHEAD_BYTES)
}

/// `429 mail_busy` with `message`.
pub fn mail_busy(message: &str) -> AppError {
    mail_busy_for(message, None)
}

/// `429 mail_busy` with `message` and the real wait, in seconds (in the body
/// and in `Retry-After`); [`MAIL_BUSY_RETRY_SECONDS`] when not known.
pub fn mail_busy_for(message: &str, seconds: Option<u64>) -> AppError {
    AppError::Api {
        status: StatusCode::TOO_MANY_REQUESTS,
        body: ApiError {
            code: ErrorCode::MailBusy,
            message: message.to_owned(),
            fields: None,
            retry_after_seconds: Some(seconds.map_or(MAIL_BUSY_RETRY_SECONDS, |s| {
                i64::try_from(s).unwrap_or(i64::MAX).max(1)
            })),
        },
    }
}

/// The engine's refusal of kept files of a saved draft
/// ([`kept_files_refusal`]): `422` (`{prefix}[i]` `kept_file_missing` or
/// `duplicate`, and `copy_field` `not_found` when the saved copy itself is
/// gone) or `413` (`{prefix}[i]` `too_large`). Nothing was sent, saved or
/// removed.
pub(super) fn kept_refused(
    err: &MailError,
    limits: &EngineLimits,
    prefix: &str,
    copy_field: &str,
) -> AppError {
    let refusal = kept_files_refusal(&err.forward, limits.max_attachment_size, prefix);
    let mut fields: Vec<FieldError> = refusal.fields.into_iter().map(field_error).collect();
    if err.field == Some(SAVED_COPY_FIELD) {
        fields.insert(
            0,
            FieldError {
                field: copy_field.to_owned(),
                code: "not_found".to_owned(),
                message: DRAFT_NOT_FOUND.to_owned(),
            },
        );
    }
    if refusal.too_large {
        message_too_large(fields)
    } else {
        AppError::validation(fields)
    }
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

/// The limits a draft must keep. The web client shows them and checks drafts
/// against them before sending; the server checks them again.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailLimitsView {
    /// Largest message: the UTF-8 bytes of subject, text and HTML plus the
    /// (decoded) bytes of every attachment.
    pub max_message_bytes: u64,
    /// Largest single attachment (decoded bytes).
    pub max_attachment_bytes: u64,
    /// Most attachments per message.
    pub max_attachments: u64,
    /// Most recipients (To, Cc and Bcc together) per message.
    pub max_recipients: u64,
    /// Largest send request body: twice `maxMessageBytes` plus 1 MiB. Any draft
    /// within the limits above fits when attachments are sent as base64 and text
    /// has no control characters other than line breaks and tabs.
    pub max_request_bytes: u64,
    /// Most messages one change (flags or move) may name, counted after
    /// conversations are expanded to their messages in the folder.
    pub max_action_messages: u64,
    /// Largest picture in the text (bytes, after any shrinking).
    pub max_picture_bytes: u64,
    /// Most pictures in the text of one message (new and kept together).
    pub max_pictures: u64,
}

impl MailLimitsView {
    fn of(limits: &EngineLimits) -> Self {
        let n = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
        Self {
            max_message_bytes: n(limits.max_draft_size),
            max_attachment_bytes: n(limits.max_attachment_size),
            max_attachments: n(limits.max_attachments),
            max_recipients: n(limits.max_recipients),
            max_request_bytes: n(max_request_bytes(limits)),
            max_action_messages: n(limits.max_action_messages),
            max_picture_bytes: n(wemailit_core::MAX_PICTURE_BYTES),
            max_pictures: n(wemailit_core::MAX_PICTURES_IN_TEXT),
        }
    }
}

/// A recipient or sender.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddressInput {
    /// Display name (at most 256 characters, no line breaks or other control
    /// characters except tab).
    #[serde(default)]
    pub name: Option<String>,
    /// `local@domain` (at most 254 characters; quoted local parts and address
    /// literals are not supported).
    pub address: String,
}

/// A file to attach.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentInput {
    /// File name shown to the recipient (1 to 255 characters, no control
    /// characters).
    pub filename: String,
    /// MIME type without parameters, e.g. `application/pdf`.
    #[schema(example = "application/pdf")]
    pub content_type: String,
    /// The file content, standard base64 with padding.
    pub content_base64: String,
}

/// A picture put in the text, new in this request (its bytes come once; the
/// saved draft keeps it afterwards, see `keptPictures`).
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PictureInput {
    /// Its Content-ID, made by the client: 32 random lowercase hexadecimal
    /// characters, then `@wemailit`. The HTML shows it with `<img
    /// src="cid:…">`.
    #[schema(example = "0123456789abcdef0123456789abcdef@wemailit")]
    pub content_id: String,
    /// File name of the part (1 to 255 characters, no control characters).
    pub filename: String,
    /// The picture: PNG, JPEG, GIF or WebP (decided by its bytes), at most
    /// `maxPictureBytes`, standard base64 with padding.
    pub content_base64: String,
    /// Keep its location and camera details. Left out or `false`: they are
    /// removed before it is saved or sent.
    #[serde(default)]
    pub keep_details: bool,
}

impl From<PictureInput> for wemailit_core::PictureInput {
    fn from(p: PictureInput) -> Self {
        Self {
            content_id: p.content_id,
            filename: p.filename,
            content_base64: p.content_base64,
            keep_details: p.keep_details,
        }
    }
}

/// A picture in the text of the saved draft to keep.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeptPictureInput {
    /// Its `index` in the saved copy (from the save's `attachments`, the
    /// entry with its `contentId`).
    #[schema(minimum = 0, maximum = 4_294_967_295_u64, format = Int64)]
    pub index: u32,
    /// Keep its location and camera details. Left out or `false`: they are
    /// removed (again).
    #[serde(default)]
    pub keep_details: bool,
}

impl From<KeptPictureInput> for wemailit_core::KeptPicture {
    fn from(k: KeptPictureInput) -> Self {
        Self {
            index: k.index,
            keep_details: k.keep_details,
        }
    }
}

/// How the message relates to a stored message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftLinkKind {
    /// A reply: sets `In-Reply-To` and `References`.
    Reply,
    /// A forward: sets `References`. Quote the original's text in `text`; its
    /// attachments go along when named in `forwardAttachments`.
    Forward,
}

/// The message this one replies to or forwards (for threading headers).
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkInput {
    /// Reply or forward.
    pub kind: DraftLinkKind,
    /// A message id of the same account, from the mail routes.
    pub message_id: String,
}

/// The body of `POST /mail/accounts/{accountId}/send`.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendMessageRequest {
    /// Generated by the client when the person presses Send (for example a
    /// UUID) and reused only for automatic retries of that press: 1 to 128
    /// ASCII letters, digits, `.`, `_`, `:` or `-`.
    #[schema(example = "3f2b8c1e-5d4a-4b7e-9c61-0a8f2e7d9b13")]
    pub idempotency_key: String,
    /// The sender. Only the account's own address is allowed; the name defaults
    /// to the account's display name.
    #[serde(default)]
    pub from: Option<AddressInput>,
    /// To.
    #[serde(default)]
    pub to: Vec<AddressInput>,
    /// Cc.
    #[serde(default)]
    pub cc: Vec<AddressInput>,
    /// Bcc: they receive the message without appearing in any header.
    #[serde(default)]
    pub bcc: Vec<AddressInput>,
    /// Subject (may be empty; at most 998 characters, no line breaks).
    #[serde(default)]
    pub subject: String,
    /// The plain-text body. Always required, also with `html`.
    pub text: String,
    /// An HTML alternative to `text`. Sent as given; never returned.
    #[serde(default)]
    pub html: Option<String>,
    /// Attachments.
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    /// Pictures put in the text, new in this request (with `html`). Their
    /// location and camera details are removed unless `keepDetails`. They
    /// count towards `maxPictures` with `draft.keptPictures`, and towards
    /// `maxMessageBytes`, not towards `maxAttachments`.
    #[serde(default)]
    pub pictures: Vec<PictureInput>,
    /// The message this one replies to or forwards. Once the message went out,
    /// the server marks that message answered (a reply) or forwarded (a
    /// forward) on the mail server, when the folder allows it; a mark that
    /// cannot be set never fails the send.
    #[serde(default)]
    pub link: Option<LinkInput>,
    /// Attachments of the forwarded message (`link.kind` `forward`) to send
    /// along, by their `index` in `GET /mail/messages/{messageId}/body`. The
    /// server takes them from the original itself; pictures sent inside it
    /// go along as ordinary files. They count towards `maxAttachments`,
    /// `maxAttachmentBytes` and `maxMessageBytes` like `attachments`.
    #[serde(default)]
    #[schema(schema_with = forward_attachments_schema)]
    pub forward_attachments: Vec<u32>,
    /// The saved draft this message was written in (from `POST
    /// /mail/accounts/{accountId}/drafts`). Once the message went out and its
    /// copy in Sent is saved, the server removes the draft from the Drafts
    /// folder; without a Sent copy the draft stays.
    #[serde(default)]
    pub draft: Option<SentDraftInput>,
}

/// The saved draft a message is sent from.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SentDraftInput {
    /// The saved copy (`messageId` of the last save, or the message opened
    /// with `GET /mail/messages/{messageId}/draft`). A message that is not a
    /// draft of yours is answered `422` (`draft.messageId` `not_found`).
    pub message_id: String,
    /// Required (may be `null`): the draft's WeMailIt id (`draftId` of the
    /// save that gave `messageId`, or of `GET /mail/messages/{messageId}/draft`).
    /// `null` only for a draft of another program that WeMailIt never saved.
    /// A copy WeMailIt wrote is sent from (and removed after the send) only
    /// when its draft id is this one; any other answers like a missing draft
    /// (`draft.messageId` `not_found`), and nothing is sent.
    #[serde(deserialize_with = "required_nullable")]
    #[schema(
        required = true,
        nullable,
        example = "0123456789abcdef0123456789abcdef"
    )]
    pub draft_id: Option<String>,
    /// Files of the saved copy to send along, by their `index` in it (from
    /// the save's `attachments`). The server takes them from the copy itself;
    /// they count towards the limits like `attachments`.
    #[serde(default)]
    #[schema(schema_with = kept_attachments_schema)]
    pub kept_attachments: Vec<u32>,
    /// Pictures in the text of the saved copy to send along, by their
    /// `index` in it. The server takes them from the copy itself, with their
    /// own Content-ID.
    #[serde(default)]
    pub kept_pictures: Vec<KeptPictureInput>,
}

/// A field that must be present but may be `null` (serde treats a missing
/// `Option` as `None` unless it is read with a function of its own).
fn required_nullable<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

/// `keptAttachments`: unsigned 32-bit indexes, as `forwardAttachments`.
pub(super) fn kept_attachments_schema() -> utoipa::openapi::schema::Array {
    use utoipa::openapi::schema::{ArrayBuilder, KnownFormat, ObjectBuilder, SchemaFormat, Type};
    ArrayBuilder::new()
        .items(
            ObjectBuilder::new()
                .schema_type(Type::Integer)
                .format(Some(SchemaFormat::KnownFormat(KnownFormat::Int64)))
                .minimum(Some(0))
                .maximum(Some(u32::MAX)),
        )
        .description(Some(
            "Files of the saved draft to keep, by their `index` (0 to 4294967295) in it. The \
             server takes them from the saved copy itself; they count towards \
             `maxAttachments`, `maxAttachmentBytes` and `maxMessageBytes` like `attachments`. \
             Default: none.",
        ))
        .build()
}

/// `forwardAttachments`: indexes are unsigned 32-bit numbers (utoipa would
/// call a `u32` `int32`, which ends at 2^31 - 1).
pub(super) fn forward_attachments_schema() -> utoipa::openapi::schema::Array {
    use utoipa::openapi::schema::{ArrayBuilder, KnownFormat, ObjectBuilder, SchemaFormat, Type};
    ArrayBuilder::new()
        .items(
            ObjectBuilder::new()
                .schema_type(Type::Integer)
                .format(Some(SchemaFormat::KnownFormat(KnownFormat::Int64)))
                .minimum(Some(0))
                .maximum(Some(u32::MAX)),
        )
        .description(Some(
            "Attachments of the forwarded message (`link.kind` `forward`) to send along, by \
             their `index` (0 to 4294967295) in `GET /mail/messages/{messageId}/body`. The \
             server takes them from the original itself; pictures sent inside it go \
             along as ordinary files. They count towards \
             `maxAttachments`, `maxAttachmentBytes` and `maxMessageBytes` like `attachments`. \
             Default: none.",
        ))
        .build()
}

/// What happened to the copy in the Sent folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SentCopyStatus {
    /// Saved in the Sent folder (`folderId`; `messageId` once synced).
    Saved,
    /// The account has no Sent folder; no copy was kept.
    NoSentFolder,
    /// Saving the copy failed. The message was sent all the same: do not resend.
    Failed,
    /// Still being saved; ask again with `GET
    /// /mail/accounts/{accountId}/sent-copies/{idempotencyKey}`.
    Pending,
    /// A repeated request: the message was sent earlier and what became of its
    /// copy is not known.
    Unknown,
}

/// The outcome of the Sent copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SentCopyView {
    /// What happened.
    pub status: SentCopyStatus,
    /// The Sent folder, when saved.
    pub folder_id: Option<String>,
    /// The stored copy, when saved and synced.
    pub message_id: Option<String>,
    /// With a send that continued a saved draft (`draft.messageId`): what
    /// became of the draft. `null` without one, while not known yet, and for
    /// a repeated request.
    pub draft_removal: Option<DraftRemovalView>,
}

/// What became of the saved draft a message was sent from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftRemovalView {
    /// It left the Drafts folder.
    Removed,
    /// The copy in Sent was not saved, so the draft stays as your copy of
    /// what was sent ("Sent · Kept Here").
    KeptHere,
    /// Not removed yet; tried again at the next sync ("Sent · Removing").
    Removing,
    /// It was not removed and will not be: a draft of another program the
    /// mail server cannot move to Trash, a server that can neither remove nor
    /// move it (or reports no message sizes), or a draft another tab or
    /// device saved over while the message was sent (the newer copy stays in
    /// Drafts).
    NotRemoved,
}

impl From<DraftRemoval> for DraftRemovalView {
    fn from(r: DraftRemoval) -> Self {
        match r {
            DraftRemoval::Removed => Self::Removed,
            DraftRemoval::KeptHere => Self::KeptHere,
            DraftRemoval::Removing => Self::Removing,
            _ => Self::NotRemoved,
        }
    }
}

impl SentCopyView {
    fn status(status: SentCopyStatus) -> Self {
        Self {
            status,
            folder_id: None,
            message_id: None,
            draft_removal: None,
        }
    }

    fn of(copy: &SentCopy) -> Self {
        match copy {
            SentCopy::Saved {
                folder_id,
                message_id,
            } => Self {
                status: SentCopyStatus::Saved,
                folder_id: Some(folder_id.0.to_string()),
                message_id: message_id.map(|m| m.0.to_string()),
                draft_removal: None,
            },
            SentCopy::NoSentFolder => Self::status(SentCopyStatus::NoSentFolder),
            SentCopy::Failed { .. } => Self::status(SentCopyStatus::Failed),
            SentCopy::Unknown => Self::status(SentCopyStatus::Unknown),
        }
    }
}

/// A recipient the mail server refused.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RejectedRecipientView {
    /// The address.
    pub address: String,
    /// The SMTP reply code (`4xx` temporary, `5xx` permanent).
    #[schema(example = 550)]
    pub code: u16,
    /// The mail server's short reason (sanitised).
    pub reason: String,
}

/// The message went out to at least one recipient.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendResultView {
    /// The `Message-ID` header, without angle brackets.
    pub message_id: String,
    /// Recipients the mail server accepted.
    pub accepted: Vec<String>,
    /// Recipients the mail server refused; the message went to the others.
    pub rejected: Vec<RejectedRecipientView>,
    /// The copy in the Sent folder.
    pub sent_copy: SentCopyView,
    /// This request repeated an earlier one with the same idempotency key, which
    /// had sent the message; nothing was sent now.
    pub replayed: bool,
}

// ---------------------------------------------------------------------------
// Sent-copy registry
// ---------------------------------------------------------------------------

/// (engine owner, account id, idempotency key).
pub(crate) type RegistryKey = (String, i64, String);

/// What the registry knows about one send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// The message went out; this is its Sent copy so far.
    Copy(SentCopyView),
    /// The send ended `outcome_unknown`.
    SendOutcomeUnknown,
}

impl Recorded {
    fn copy(self) -> Option<SentCopyView> {
        match self {
            Self::Copy(v) => Some(v),
            Self::SendOutcomeUnknown => None,
        }
    }
}

/// Sent-copy outcomes by owner, account and idempotency key (see the module
/// docs).
#[derive(Debug, Default)]
pub struct SentCopyRegistry {
    map: HashMap<RegistryKey, (i64, Recorded)>,
    /// Keys in insertion order with their insertion time; entries whose time no
    /// longer matches the map are stale and skipped.
    order: VecDeque<(RegistryKey, i64)>,
}

impl SentCopyRegistry {
    /// Records (or replaces) the outcome for `key`.
    pub(crate) fn insert(&mut self, key: RegistryKey, copy: Recorded, now: i64) {
        self.prune(now);
        while self.map.len() >= MAX_SENT_COPIES && !self.map.contains_key(&key) {
            if !self.pop_oldest() {
                break;
            }
        }
        self.map.insert(key.clone(), (now, copy));
        self.order.push_back((key, now));
        if self.order.len() > 2 * MAX_SENT_COPIES {
            let map = &self.map;
            self.order
                .retain(|(k, t)| map.get(k).is_some_and(|(at, _)| at == t));
        }
    }

    /// The outcome for `key`, if recorded and not expired.
    pub(crate) fn get(&self, key: &RegistryKey, now: i64) -> Option<Recorded> {
        self.map
            .get(key)
            .filter(|(at, _)| at + SENT_COPY_TTL > now)
            .map(|(_, copy)| copy.clone())
    }

    fn pop_oldest(&mut self) -> bool {
        while let Some((k, t)) = self.order.pop_front() {
            if self.map.get(&k).is_some_and(|(at, _)| *at == t) {
                self.map.remove(&k);
                return true;
            }
        }
        false
    }

    fn prune(&mut self, now: i64) {
        while let Some((_, t)) = self.order.front() {
            if t + SENT_COPY_TTL > now {
                break;
            }
            if let Some((k, t)) = self.order.pop_front() {
                if self.map.get(&k).is_some_and(|(at, _)| *at == t) {
                    self.map.remove(&k);
                }
            }
        }
    }

    /// Recorded outcomes (for tests).
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is recorded.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Whether `value` has no control characters (tab allowed if `allow_tab`).
fn no_controls(value: &str, allow_tab: bool) -> bool {
    !value
        .chars()
        .any(|c| c.is_control() && !(allow_tab && c == '\t'))
}

/// The engine's address rules: `local@domain`, dot-atoms without specials,
/// whitespace or control characters, at most 254 bytes.
fn address_ok(address: &str) -> bool {
    const SPECIALS: &[char] = &['<', '>', '(', ')', '[', ']', '\\', ',', ';', ':', '"', '@'];
    if !no_controls(address, false) || address.len() > 254 {
        return false;
    }
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    let dot_atom_ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.ends_with('.')
            && !s.contains("..")
            && !s
                .chars()
                .any(|c| c.is_whitespace() || SPECIALS.contains(&c))
    };
    dot_atom_ok(local)
        && dot_atom_ok(domain)
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

/// The engine's MIME type rule: a bare `type/subtype` of token characters.
fn content_type_ok(value: &str) -> bool {
    let token_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    };
    matches!(value.split_once('/'), Some((t, s)) if token_ok(t) && token_ok(s))
}

fn check_name(errors: &mut Errors, field: &str, name: Option<&str>) {
    if let Some(name) = name {
        if !no_controls(name, true) || name.chars().count() > MAX_NAME_CHARS {
            errors.add(
                field,
                "invalid",
                "Use at most 256 characters without line breaks.",
            );
        }
    }
}

/// The name to send with, if any (trimmed, empty means none).
fn clean_name(name: Option<String>) -> Option<String> {
    name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
}

/// A validated draft, ready for the engine.
struct Prepared {
    key: IdempotencyKey,
    draft: Draft,
    /// Each recipient's place in the request (`to[0]` …) and address.
    recipients: Vec<(String, String)>,
}

/// The parts of a message shared by sending and saving a draft, before
/// they are checked.
pub(super) struct DraftFields {
    pub from: Option<AddressInput>,
    pub to: Vec<AddressInput>,
    pub cc: Vec<AddressInput>,
    pub bcc: Vec<AddressInput>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<AttachmentInput>,
    /// Whether the link is a forward.
    pub forwarding: bool,
    pub forward_attachments: Vec<u32>,
    /// Files kept from the saved copy of the draft, by index.
    pub kept_attachments: Vec<u32>,
    /// The saved copy of the draft, already parsed.
    pub saved_copy: Option<MessageId>,
    /// New pictures in the text.
    pub pictures: Vec<PictureInput>,
    /// Pictures in the text kept from the saved copy.
    pub kept_pictures: Vec<KeptPictureInput>,
}

/// Validates `req` for sending from `account`: `422` with every problem found, or
/// `413` when the decoded draft is over the limits.
fn prepare(
    req: SendMessageRequest,
    account: &Account,
    limits: &EngineLimits,
) -> ApiResult<Prepared> {
    let mut errors = Errors::default();
    let key = IdempotencyKey::new(req.idempotency_key);
    if key.is_err() {
        errors.add(
            "idempotencyKey",
            "invalid",
            "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.",
        );
    }
    let (saved_copy, saved_draft_id, kept_attachments, kept_pictures) = match req.draft {
        Some(d) => (
            saved_copy_id(&mut errors, "draft.messageId", &d.message_id),
            d.draft_id,
            d.kept_attachments,
            d.kept_pictures,
        ),
        None => (None, None, Vec::new(), Vec::new()),
    };
    let fields = DraftFields {
        from: req.from,
        to: req.to,
        cc: req.cc,
        bcc: req.bcc,
        subject: req.subject,
        text: req.text,
        html: req.html,
        attachments: req.attachments,
        forwarding: req
            .link
            .as_ref()
            .is_some_and(|l| l.kind == DraftLinkKind::Forward),
        forward_attachments: req.forward_attachments,
        kept_attachments,
        saved_copy,
        pictures: req.pictures,
        kept_pictures,
    };
    let (mut draft, recipients) = prepare_fields(fields, account, limits, errors, true)?;
    // Checked by the engine against the copy's own record: a mismatch reads
    // like a missing draft.
    draft.saved_draft_id = saved_draft_id;
    let Ok(key) = key else {
        // Unreachable: a bad key is a field error, refused above.
        return Err(AppError::validation(Vec::new()));
    };
    Ok(Prepared {
        key,
        draft,
        recipients,
    })
}

/// The saved copy named in a request, or a field error (`not_found`, like any
/// id that is not the person's).
pub(super) fn saved_copy_id(errors: &mut Errors, field: &str, raw: &str) -> Option<MessageId> {
    if let Ok(id) = parse_id(raw) {
        Some(MessageId(id))
    } else {
        errors.add(field, "not_found", DRAFT_NOT_FOUND);
        None
    }
}

/// The text of a saved draft that is not found.
pub(super) const DRAFT_NOT_FOUND: &str =
    "The saved draft was not found. It may have been sent or deleted elsewhere.";

/// Checks the shared parts of a message (`sending`: at least one recipient is
/// needed) and builds the engine's draft: `422` with every problem found (and
/// any already in `errors`), or `413` when the decoded draft is over the
/// limits. The sender is always the account's own address.
#[allow(clippy::too_many_lines)] // one check per field, in request order
pub(super) fn prepare_fields(
    req: DraftFields,
    account: &Account,
    limits: &EngineLimits,
    mut errors: Errors,
    sending: bool,
) -> ApiResult<(Draft, Vec<(String, String)>)> {
    let mut from_name = None;
    if let Some(from) = req.from {
        check_name(&mut errors, "from.name", from.name.as_deref());
        if !from.address.eq_ignore_ascii_case(&account.config.email) {
            errors.add(
                "from.address",
                "not_allowed",
                "You can only send from this account's own address.",
            );
        }
        from_name = clean_name(from.name);
    }
    let mut recipients = Vec::new();
    let mut lists: [Vec<EmailAddress>; 3] = Default::default();
    for (list, (field, input)) in
        lists
            .iter_mut()
            .zip([("to", req.to), ("cc", req.cc), ("bcc", req.bcc)])
    {
        for (i, a) in input.into_iter().enumerate() {
            check_name(
                &mut errors,
                &format!("{field}[{i}].name"),
                a.name.as_deref(),
            );
            let address = a.address.trim().to_owned();
            if !address_ok(&address) {
                errors.add(
                    format!("{field}[{i}].address"),
                    "invalid",
                    "This is not a complete email address.",
                );
            }
            recipients.push((format!("{field}[{i}]"), address.clone()));
            list.push(EmailAddress {
                name: clean_name(a.name),
                address,
            });
        }
    }
    if recipients.is_empty() && sending {
        errors.add(
            "to",
            "required",
            "Add at least one recipient in To, Cc or Bcc.",
        );
    } else if recipients.len() > limits.max_recipients {
        errors.add(
            "recipients",
            "too_many",
            format!(
                "A message can go to at most {} recipients.",
                limits.max_recipients
            ),
        );
    }
    if !no_controls(&req.subject, true) {
        errors.add(
            "subject",
            "invalid",
            "The subject must not contain line breaks.",
        );
    } else if req.subject.chars().count() > MAX_SUBJECT_CHARS {
        errors.add("subject", "too_long", "Use at most 998 characters.");
    }
    if req.text.contains('\0') {
        errors.add(
            "text",
            "invalid",
            "The text must not contain NUL characters.",
        );
    }
    if req.html.as_deref().is_some_and(|h| h.contains('\0')) {
        errors.add(
            "html",
            "invalid",
            "The HTML must not contain NUL characters.",
        );
    }
    if !req.forward_attachments.is_empty() && !req.forwarding {
        errors.add(
            "forwardAttachments",
            "not_allowed",
            "Attachments of the original can only be sent along with a forward.",
        );
    } else if req.forward_attachments.len() <= limits.max_attachments {
        // Named twice: refused before anything is looked up (the engine
        // refuses it too).
        let twice = forward_refusal(
            &duplicate_places(&req.forward_attachments)
                .into_iter()
                .map(|place| (place, ForwardProblem::Duplicate))
                .collect::<Vec<_>>(),
            limits.max_attachment_size,
        );
        for f in twice.into_iter().flat_map(|r| r.fields) {
            errors.add(f.field, f.code, f.message);
        }
    }
    let kept_field = if sending {
        "draft.keptAttachments"
    } else {
        "keptAttachments"
    };
    if !req.kept_attachments.is_empty() && req.saved_copy.is_none() {
        errors.add(
            kept_field,
            "not_allowed",
            "Files can only be kept from a saved copy of the draft.",
        );
    } else if req.kept_attachments.len() <= limits.max_attachments {
        for place in duplicate_places(&req.kept_attachments) {
            errors.add(
                format!("{kept_field}[{place}]"),
                "duplicate",
                "This file of the saved draft is listed twice.",
            );
        }
    }
    if req
        .attachments
        .len()
        .saturating_add(req.forward_attachments.len())
        .saturating_add(req.kept_attachments.len())
        > limits.max_attachments
    {
        errors.add(
            "attachments",
            "too_many",
            format!(
                "A message can carry at most {} attachments.",
                limits.max_attachments
            ),
        );
    }
    let mut too_large: Vec<FieldError> = Vec::new();
    let mut attachments = Vec::with_capacity(req.attachments.len().min(limits.max_attachments));
    for (i, a) in req.attachments.into_iter().enumerate() {
        let filename = a.filename.trim();
        if filename.is_empty()
            || filename.chars().count() > MAX_FILENAME_CHARS
            || !no_controls(filename, false)
        {
            errors.add(
                format!("attachments[{i}].filename"),
                "invalid",
                "Use a file name of 1 to 255 characters.",
            );
        }
        if !content_type_ok(&a.content_type) {
            errors.add(
                format!("attachments[{i}].contentType"),
                "invalid",
                "Use a MIME type such as application/pdf, without parameters.",
            );
        }
        // Refuse a file that is clearly too large before decoding it.
        if a.content_base64.len() / 4 * 3 > limits.max_attachment_size.saturating_add(3) {
            too_large.push(attachment_too_large(i, limits));
            continue;
        }
        match base64::engine::general_purpose::STANDARD.decode(a.content_base64.as_bytes()) {
            Ok(data) if data.len() > limits.max_attachment_size => {
                too_large.push(attachment_too_large(i, limits));
            }
            Ok(data) => attachments.push(OutgoingAttachment {
                filename: filename.to_owned(),
                content_type: a.content_type.to_ascii_lowercase(),
                data,
            }),
            Err(_) => errors.add(
                format!("attachments[{i}].contentBase64"),
                "invalid",
                "The file content is not valid base64.",
            ),
        }
    }
    let kept_pictures: Vec<wemailit_core::KeptPicture> =
        req.kept_pictures.into_iter().map(Into::into).collect();
    let pictures = wemailit_core::read_picture_inputs(
        req.pictures.into_iter().map(Into::into).collect(),
        &kept_pictures,
        if sending {
            "draft.keptPictures"
        } else {
            "keptPictures"
        },
        req.saved_copy.is_some(),
    );
    for f in pictures.invalid {
        errors.add(f.field, f.code, f.message);
    }
    too_large.extend(pictures.too_large.into_iter().map(field_error));
    if !errors.is_empty() {
        return Err(AppError::validation(errors.into_vec()));
    }
    let pictures = pictures.pictures;
    let size = attachments
        .iter()
        .fold(req.subject.len() + req.text.len(), |n, a| {
            n.saturating_add(a.data.len())
        })
        .saturating_add(req.html.as_ref().map_or(0, String::len))
        .saturating_add(pictures.iter().map(|p| p.data.len()).sum::<usize>());
    if too_large.is_empty() && size > limits.max_draft_size {
        too_large.push(field_error(message_over_limit(limits.max_draft_size)));
    }
    if !too_large.is_empty() {
        return Err(message_too_large(too_large));
    }
    let [to, cc, bcc] = lists;
    let display = account.config.display_name.trim();
    let name = from_name.or_else(|| (!display.is_empty()).then(|| display.to_owned()));
    Ok((
        Draft {
            from: Some(EmailAddress {
                name,
                address: account.config.email.clone(),
            }),
            to,
            cc,
            bcc,
            reply_to: Vec::new(),
            subject: req.subject,
            text: req.text,
            html: req.html,
            attachments,
            link: None,
            forward_attachments: req.forward_attachments,
            saved_copy: req.saved_copy,
            // Set by the caller from `draft.draftId`.
            saved_draft_id: None,
            kept_attachments: req.kept_attachments,
            pictures,
            kept_pictures,
        },
        recipients,
    ))
}

/// The engine's refusal of a picture in the text ([`MailError::picture`]):
/// `413` or `422` with the picture's field, worded like the desktop app's.
pub(super) fn picture_refused(err: &MailError, kept_prefix: &str) -> Option<AppError> {
    let (too_large, f) = wemailit_core::picture_answer(err, kept_prefix)?;
    let fields = vec![field_error(f)];
    Some(if too_large {
        message_too_large(fields)
    } else {
        AppError::validation(fields)
    })
}

fn field_error(e: SendFieldError) -> FieldError {
    FieldError {
        field: e.field,
        code: e.code.to_owned(),
        message: e.message,
    }
}

/// `413 message_too_large` with `fields`.
fn message_too_large(fields: Vec<FieldError>) -> AppError {
    AppError::Api {
        status: StatusCode::PAYLOAD_TOO_LARGE,
        body: ApiError {
            code: ErrorCode::MessageTooLarge,
            message: MESSAGE_TOO_LARGE.to_owned(),
            fields: Some(fields),
            retry_after_seconds: None,
        },
    }
}

/// The engine's refusal of forwarded attachments ([`MailError::forward`]):
/// `422` (`forwardAttachments[i]` `not_found` or `duplicate`) or `413`
/// (`forwardAttachments[i]` `too_large`), worded by the engine's shared
/// [`forward_refusal`] like the desktop app's.
fn forward_refused(err: &MailError, limits: &EngineLimits) -> AppError {
    match forward_refusal(&err.forward, limits.max_attachment_size) {
        Some(ForwardRefusal {
            too_large: true,
            fields,
        }) => message_too_large(fields.into_iter().map(field_error).collect()),
        Some(ForwardRefusal { fields, .. }) => {
            AppError::validation(fields.into_iter().map(field_error).collect())
        }
        None => AppError::validation(vec![field_error(forward_not_found(None))]),
    }
}

fn attachment_too_large(i: usize, limits: &EngineLimits) -> FieldError {
    FieldError {
        field: format!("attachments[{i}]"),
        code: "too_large".to_owned(),
        message: format!(
            "Each file can be at most {} bytes.",
            limits.max_attachment_size
        ),
    }
}

/// `422 mail_authentication_failed`: no mailbox password is stored for the
/// account, so nothing can be sent from it. Signing in with the mailbox password
/// stores it again for accounts at the current Mail Server; an account at a mail
/// server the administrator replaced stays without one.
fn no_stored_password() -> AppError {
    AppError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::MailAuthenticationFailed,
        "No mailbox password is stored for this account: the mail server refused it, or the \
         administrator changed the mail server. Nothing was sent.",
    )
}

fn link_not_found() -> AppError {
    let mut e = Errors::default();
    e.add(
        "link.messageId",
        "not_found",
        "The message you are replying to or forwarding was not found.",
    );
    AppError::validation(e.into_vec())
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Maps a failed send. Nothing was sent, except for `outcome_unknown`.
fn send_error(
    err: &MailError,
    recipients: &[(String, String)],
    (has_link, has_draft): (bool, bool),
    limits: &EngineLimits,
) -> AppError {
    if let Some(answer) = super::mail::scheduled_sending(err) {
        return answer;
    }
    match err.code {
        MailCode::Busy => mail_busy("The mail connections are busy. Wait a moment and try again."),
        MailCode::OutcomeUnknown => AppError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::SendOutcomeUnknown,
            "The connection to the mail server broke after the message was handed over, so it \
             may have been sent. Check the Sent folder or ask a recipient before sending it \
             again.",
        ),
        MailCode::ServerRejected if !err.rejected.is_empty() => recipients_refused(err, recipients),
        // A picture in the text the engine refused, by its place.
        _ if err.picture.is_some() => picture_refused(err, "draft.keptPictures")
            .unwrap_or_else(|| AppError::validation(Vec::new())),
        // Kept files of the saved draft it no longer has (or a saved draft
        // that is gone while files of it are kept), by place.
        _ if matches!(err.field, Some(KEPT_FILES_FIELD | SAVED_COPY_FIELD)) => {
            kept_refused(err, limits, "draft.keptAttachments", "draft.messageId")
        }
        // Attachments of the original the engine refused, by place.
        MailCode::InvalidInput | MailCode::TooLarge if !err.forward.is_empty() => {
            forward_refused(err, limits)
        }
        // The engine's own size limits, met only with the real size of
        // forwarded attachments (everything else was checked before).
        MailCode::TooLarge if matches!(err.field, Some("draft" | "attachments.data")) => {
            message_too_large(vec![field_error(message_over_limit(limits.max_draft_size))])
        }
        MailCode::TooLarge => AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::MessageTooLarge,
            "The mail server refused the message because it is too large.",
        ),
        // Only an SMTP 535 (or a password missing meanwhile) arrives here; a
        // temporary refusal is `ServerRejected`, below. Deliberately not
        // `password_rejected`: a refused SMTP sign-in alone must not delete the
        // stored password or end sessions (see the module docs).
        MailCode::AuthenticationFailed => AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::SendSignInRejected,
            "The mail server did not accept the sign-in for sending. Nothing was sent.",
        ),
        // The link was looked up before sending: a missing message now is
        // the saved draft (sent or deleted elsewhere, or not a draft of yours).
        MailCode::NotFound if has_draft => {
            let mut e = Errors::default();
            e.add("draft.messageId", "not_found", DRAFT_NOT_FOUND);
            AppError::validation(e.into_vec())
        }
        MailCode::NotFound if has_link => link_not_found(),

        // Only with a link that is not a forward: refused by `prepare` first.
        MailCode::InvalidInput if err.field == Some("forward_attachments") => {
            let mut e = Errors::default();
            e.add(
                "forwardAttachments",
                "not_allowed",
                "Attachments of the original can only be sent along with a forward.",
            );
            AppError::validation(e.into_vec())
        }
        MailCode::InvalidInput => {
            let mut e = Errors::default();
            e.add(
                "message",
                "invalid",
                "The message could not be sent as it is.",
            );
            AppError::validation(e.into_vec())
        }
        _ => mail_error(err),
    }
}

/// `422 recipients_refused`, one field per refused recipient.
fn recipients_refused(err: &MailError, recipients: &[(String, String)]) -> AppError {
    let mut used = HashSet::new();
    let fields = err
        .rejected
        .iter()
        .map(|r| {
            let place = recipients
                .iter()
                .enumerate()
                .find(|(i, (_, a))| a.eq_ignore_ascii_case(&r.address) && !used.contains(i))
                .map(|(i, (f, _))| (i, f.clone()));
            let field = match place {
                Some((i, f)) => {
                    used.insert(i);
                    f
                }
                None => "recipients".to_owned(),
            };
            FieldError {
                field,
                code: r.code.to_string(),
                message: r.reason.clone(),
            }
        })
        .collect();
    AppError::Api {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        body: ApiError {
            code: ErrorCode::RecipientsRefused,
            message: "The mail server refused every recipient. Nothing was sent.".to_owned(),
            fields: Some(fields),
            retry_after_seconds: None,
        },
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The limits a draft must keep.
#[utoipa::path(
    get,
    path = "/mail/limits",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The draft limits", body = MailLimitsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
    )
)]
pub async fn limits(mail: MailAccess) -> Json<MailLimitsView> {
    Json(MailLimitsView::of(&mail.limits()))
}

/// The declared `Content-Length`, if any.
pub(super) fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
}

/// Reads the body: at most `limit` bytes, within the size-dependent deadline.
pub(super) async fn read_body(
    body: Body,
    limit: usize,
    declared: Option<u64>,
) -> Result<Bytes, Box<Response>> {
    let expected = declared.unwrap_or(u64::try_from(limit).unwrap_or(u64::MAX));
    let deadline = BODY_BASE_DEADLINE + Duration::from_secs(expected / BODY_MIN_RATE);
    match tokio::time::timeout(deadline, Limited::new(body, limit).collect()).await {
        Err(_) => Err(Box::new(StatusCode::REQUEST_TIMEOUT.into_response())),
        Ok(Err(err)) if err.downcast_ref::<LengthLimitError>().is_some() => {
            Err(Box::new(payload_too_large().into_response()))
        }
        Ok(Err(_)) => Err(Box::new(unreadable_body().into_response())),
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
    }
}

/// What a finished send hands back to the request.
type Sent = (
    SendReport,
    bool,
    tokio::sync::oneshot::Receiver<SentCopyView>,
);

/// Sends in a task of its own holding `slot`, so a client that goes away neither
/// frees the slot early nor skips the counting. Records the outcome under `key`.
fn spawn_send(
    mail: MailAccess,
    slot: super::mail::SendSlot,
    account: AccountId,
    draft: Draft,
    key: IdempotencyKey,
    recipients: u32,
    known: bool,
) -> tokio::task::JoinHandle<Result<Sent, MailError>> {
    tokio::spawn(async move {
        let _slot = slot;
        let key_text = key.as_str().to_owned();
        match mail.mail().send_message(account, draft, Some(key)).await {
            Ok(outcome) => {
                let replayed = outcome.replayed;
                if !replayed {
                    mail.count_send(recipients);
                    mail.record_sent_copy(
                        account,
                        &key_text,
                        Recorded::Copy(SentCopyView::status(SentCopyStatus::Pending)),
                    );
                }
                let (tx, rx) = tokio::sync::oneshot::channel();
                let copy_mail = mail.clone();
                tokio::spawn(async move {
                    let (copy, draft) = outcome.sent_copy.into_parts();
                    let mut copy = SentCopyView::of(&copy.outcome().await);
                    if let Some(draft) = draft {
                        // Decided right after the Sent copy (bounded by the
                        // engine's own time limit for it).
                        copy.draft_removal = Some(draft.outcome().await.into());
                    }
                    let recorded = copy_mail
                        .sent_copy(account, &key_text)
                        .and_then(Recorded::copy);
                    let view = match recorded {
                        // A repeat learns nothing new about a copy recorded here.
                        Some(v) if replayed && copy.status == SentCopyStatus::Unknown => v,
                        _ => {
                            copy_mail.record_sent_copy(
                                account,
                                &key_text,
                                Recorded::Copy(copy.clone()),
                            );
                            copy
                        }
                    };
                    let _ = tx.send(view);
                });
                Ok((outcome.report, replayed, rx))
            }
            Err(err) => {
                if err.code == MailCode::OutcomeUnknown {
                    if !known {
                        mail.count_send(recipients);
                    }
                    mail.record_sent_copy(account, &key_text, Recorded::SendOutcomeUnknown);
                }
                Err(err)
            }
        }
    })
}

/// Checks the link of a reply or forward: a message of this person in the same
/// account; anything else is the same `422` (`link.messageId`, `not_found`).
pub(super) async fn resolve_link(
    mail: &MailAccess,
    account: AccountId,
    kind: DraftLinkKind,
    raw: &str,
) -> ApiResult<DraftLink> {
    let id = MessageId(parse_id(raw).map_err(|_| link_not_found())?);
    match mail.mail().message(id).await {
        Ok(m) if m.account_id == account => {}
        Ok(_) => return Err(link_not_found()),
        Err(e) if e.code == MailCode::NotFound => return Err(link_not_found()),
        Err(e) => return Err(mail_error(&e)),
    }
    Ok(match kind {
        DraftLinkKind::Reply => DraftLink::Reply(id),
        DraftLinkKind::Forward => DraftLink::Forward(id),
    })
}

/// Send a message from one of your accounts.
///
/// The body may be larger than the usual 64 KiB: up to `maxRequestBytes` from
/// `GET /mail/limits`. `200` means the message went out to at least one
/// recipient; `502 send_outcome_unknown` means it may have been sent; every
/// other error means nothing was sent. A repeat with the same `idempotencyKey`
/// never sends again.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/send",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Account id")),
    request_body = SendMessageRequest,
    responses(
        (status = 200, description = "Sent to at least one recipient (see `rejected`), or a repeat of such a send (`replayed`)", body = SendResultView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 408, description = "The body did not arrive in time (no body)"),
        (status = 413, description = "`payload_too_large` (the request body is over `maxRequestBytes`) or `message_too_large`: the draft is over the limits (`fields`: `attachments[i]` or `forwardAttachments[i]` `too_large` for a file over `maxAttachmentBytes`, `message` `too_large` for a message over `maxMessageBytes`, also with the original's files), or the mail server refused its size (no `fields`)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (see `fields`; `link.messageId` with code `not_found` for a message that is not yours or not in this account; `forwardAttachments` `not_allowed` without a forward link, `forwardAttachments[i]` `duplicate` for an index named twice and `not_found` for one the original has no forwardable file at; `draft.messageId` `not_found` for a saved draft that is gone, not yours, or whose draft id is not `draft.draftId`, with `draft.keptAttachments[i]` `kept_file_missing` for each kept file; nothing sent),`recipients_refused` (every recipient refused, nothing sent), `send_sign_in_rejected` (the outgoing server refused the sign-in with `535`; nothing sent; the stored password is kept) or `mail_authentication_failed` (no mailbox password is stored for the account, for example after the administrator changed the mail server; sign in with it again; nothing sent)", body = ApiError),
        (status = 429, description = "`mail_busy` (retry with the same idempotency key) or `rate_limited`", body = ApiError),
        (status = 502, description = "`send_outcome_unknown` (may have been sent: do not resend) or `mail_server_unavailable` (not sent)", body = ApiError),
        (status = 504, description = "`mail_server_timeout` (not sent)", body = ApiError),
    )
)]
pub async fn send(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    let account_id = AccountId(parse_id(&account)?);
    let account = mail
        .mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(not_found)?;
    if !mail.has_stored_password(account_id) {
        // Trust withdrawn (the checking server changed) or rejected earlier:
        // refuse before the body is read and before any server is contacted.
        return Err(no_stored_password());
    }
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let limits = mail.limits();
    let max_request = max_request_bytes(&limits);
    let declared = content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(max_request).unwrap_or(u64::MAX)) {
        return Err(payload_too_large());
    }
    let slot = mail.begin_send()?;
    let bytes = match read_body(body, max_request, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let request: SendMessageRequest = parse_json(&bytes)?;
    drop(bytes);
    let link = request
        .link
        .as_ref()
        .map(|l| (l.kind, l.message_id.clone()));
    let Prepared {
        key,
        mut draft,
        recipients: places,
    } = prepare(request, &account, &limits)?;

    let recipients = u32::try_from(places.len()).unwrap_or(u32::MAX);
    // The key first: a repeat of a send answered here or recorded by the
    // engine answers from that record (the engine never sends it again), so it
    // is neither refused by the rate limits nor by a link or an original that
    // changed meanwhile: a retry after a lost answer always learns the outcome.
    let known = mail.sent_copy(account_id, key.as_str()).is_some()
        || mail
            .mail()
            .send_key_recorded(account_id, key.clone())
            .await
            .map_err(|e| mail_error(&e))?;
    if let Some((kind, raw)) = link {
        draft.link = Some(if known {
            // Not looked up: the engine answers from the record first.
            let id = MessageId(parse_id(&raw).map_err(|_| link_not_found())?);
            match kind {
                DraftLinkKind::Reply => DraftLink::Reply(id),
                DraftLinkKind::Forward => DraftLink::Forward(id),
            }
        } else {
            // The budget before the link and before the engine touches the
            // original of a forward.
            mail.check_send_budget(recipients)?;
            resolve_link(&mail, account_id, kind, &raw).await?
        });
    } else if !known {
        mail.check_send_budget(recipients)?;
    }
    let has_link = (draft.link.is_some(), draft.saved_copy.is_some());
    let task = spawn_send(
        mail.clone(),
        slot,
        account_id,
        draft,
        key,
        recipients,
        known,
    );
    let joined = task
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("send task failed: {e}")))?;
    let (report, replayed, rx) = match joined {
        Ok(v) => v,
        Err(err) => return Err(send_error(&err, &places, has_link, &limits)),
    };
    let sent_copy = match tokio::time::timeout(mail.sent_copy_wait(), rx).await {
        Ok(Ok(view)) => view,
        _ => SentCopyView::status(SentCopyStatus::Pending),
    };
    Ok(Json(result_view(report, sent_copy, replayed)).into_response())
}

fn result_view(report: SendReport, sent_copy: SentCopyView, replayed: bool) -> SendResultView {
    SendResultView {
        message_id: report.message_id,
        accepted: report.accepted,
        rejected: report
            .rejected
            .into_iter()
            .map(|r| RejectedRecipientView {
                address: r.address,
                code: r.code,
                reason: r.reason,
            })
            .collect(),
        sent_copy,
        replayed,
    }
}

/// The outcome of the Sent copy of a send of yours, by its idempotency key.
///
/// Kept for an hour after the send, in memory only.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
    tag = "mail",
    security(("session" = [])),
    params(
        ("accountId" = String, Path, description = "Account id"),
        ("idempotencyKey" = String, Path, description = "The idempotency key of the send"),
    ),
    responses(
        (status = 200, description = "The Sent copy's outcome so far", body = SentCopyView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such send of yours on this account, or no longer known (expired or the server restarted)", body = ApiError),
    )
)]
pub async fn sent_copy(
    mail: MailAccess,
    Path((account, key)): Path<(String, String)>,
) -> ApiResult<Json<SentCopyView>> {
    let id = AccountId(parse_id(&account)?);
    // The registry is keyed by person, not by session: an account this session
    // does not see (a Mailbox Login session sees only accounts at the server that
    // checked it) answers like a missing one, even if a send from another session
    // of the person recorded something under it.
    if !mail
        .mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .iter()
        .any(|a| a.id == id)
    {
        return Err(not_found());
    }
    match mail.sent_copy(id, &key) {
        Some(Recorded::Copy(view)) => Ok(Json(view)),
        _ => Err(not_found()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine's late refusals of forwarded files, as the desktop app maps
    /// them (`apps/desktop/src-tauri/src/commands/send.rs`, the same test).
    #[test]
    #[allow(clippy::too_many_lines)] // one refusal after another, forwarded then kept files
    fn the_engines_forward_refusals_map_as_on_the_desktop() {
        let mut limits = EngineLimits::default();
        limits.max_attachment_size = 10;
        limits.max_draft_size = 50;
        let engine = |code, field, forward| MailError {
            code,
            message: "x".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward,
            retry_after: None,
            picture: None,
        };
        let answer = |e: AppError| match e {
            AppError::Api { status, body } => (
                status.as_u16(),
                body.message,
                body.fields
                    .unwrap_or_default()
                    .into_iter()
                    .map(|f| (f.field, f.code, f.message))
                    .collect::<Vec<_>>(),
            ),
            other @ AppError::Internal(_) => panic!("{other:?}"),
        };
        let (status, _, fields) = answer(send_error(
            &engine(
                MailCode::InvalidInput,
                Some("forward_attachments"),
                vec![(0, ForwardProblem::TooLarge), (2, ForwardProblem::NotFound)],
            ),
            &[],
            (true, false),
            &limits,
        ));
        assert_eq!(status, 422);
        assert_eq!(
            fields,
            [(
                "forwardAttachments[2]".to_owned(),
                "not_found".to_owned(),
                "The original has no such attachment to forward.".to_owned()
            )]
        );
        let (status, message, fields) = answer(send_error(
            &engine(
                MailCode::TooLarge,
                Some("forward_attachments"),
                vec![(1, ForwardProblem::TooLarge)],
            ),
            &[],
            (true, false),
            &limits,
        ));
        assert_eq!(status, 413);
        assert_eq!(message, "The message is larger than WeMailIt sends.");
        assert_eq!(
            fields,
            [(
                "forwardAttachments[1]".to_owned(),
                "too_large".to_owned(),
                "Each file can be at most 10 bytes.".to_owned()
            )]
        );
        let (status, _, fields) = answer(send_error(
            &engine(MailCode::TooLarge, Some("draft"), Vec::new()),
            &[],
            (true, false),
            &limits,
        ));
        assert_eq!(status, 413);
        assert_eq!(
            fields,
            [(
                "message".to_owned(),
                "too_large".to_owned(),
                "A message can carry at most 50 bytes in all.".to_owned()
            )]
        );
        let (_, _, fields) = answer(send_error(
            &engine(
                MailCode::InvalidInput,
                Some("forward_attachments"),
                Vec::new(),
            ),
            &[],
            (true, false),
            &limits,
        ));
        assert_eq!(
            (fields[0].0.as_str(), fields[0].1.as_str()),
            ("forwardAttachments", "not_allowed")
        );
        // Kept files of the saved draft, by place; the draft itself gone.
        let (status, _, fields) = answer(send_error(
            &engine(
                MailCode::InvalidInput,
                Some(KEPT_FILES_FIELD),
                vec![(1, ForwardProblem::NotFound)],
            ),
            &[],
            (false, true),
            &limits,
        ));
        assert_eq!(status, 422);
        assert_eq!(
            (fields[0].0.as_str(), fields[0].1.as_str()),
            ("draft.keptAttachments[1]", "kept_file_missing")
        );
        let (status, _, fields) = answer(send_error(
            &engine(
                MailCode::NotFound,
                Some(SAVED_COPY_FIELD),
                vec![(0, ForwardProblem::NotFound)],
            ),
            &[],
            (false, true),
            &limits,
        ));
        assert_eq!(status, 422);
        let named: Vec<(&str, &str)> = fields
            .iter()
            .map(|(f, c, _)| (f.as_str(), c.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("draft.messageId", "not_found"),
                ("draft.keptAttachments[0]", "kept_file_missing")
            ]
        );
    }

    #[test]
    fn addresses_follow_the_engine_rules() {
        for ok in [
            "a@example.org",
            "first.last+tag@sub.example.co",
            "ü@exämple.de",
        ] {
            assert!(address_ok(ok), "{ok}");
        }
        for bad in [
            "",
            "a",
            "a@",
            "@b",
            "a b@c.d",
            "a@b c",
            "a@@b",
            "\"a\"@b",
            "a@[1.2.3.4]",
            ".a@b",
            "a..b@c",
            "a@b_c",
            "a\r\nBcc: x@y@z",
            "a@b\n",
        ] {
            assert!(!address_ok(bad), "{bad:?}");
        }
        assert!(!address_ok(&format!("{}@b.c", "a".repeat(260))));
    }

    #[test]
    fn content_types_are_bare_mime_types() {
        assert!(content_type_ok("application/pdf"));
        assert!(content_type_ok("image/svg+xml"));
        for bad in [
            "",
            "pdf",
            "text/plain; charset=utf-8",
            "a/b\r\nX: y",
            "/x",
            "x/",
        ] {
            assert!(!content_type_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_request_limit_leaves_room_for_base64_and_escaping() {
        let limits = EngineLimits::default();
        let max = max_request_bytes(&limits);
        assert_eq!(max, 2 * 25 * 1024 * 1024 + 1024 * 1024);
        // A draft of only attachments, at the limit, as base64.
        assert!(limits.max_draft_size.div_ceil(3) * 4 < max);
    }

    #[test]
    fn the_registry_expires_and_is_bounded() {
        let mut r = SentCopyRegistry::default();
        let key = |i: usize| ("user:x".to_owned(), 1, format!("k{i}"));
        let saved = Recorded::Copy(SentCopyView::status(SentCopyStatus::Saved));
        r.insert(key(0), saved.clone(), 0);
        assert_eq!(r.get(&key(0), SENT_COPY_TTL - 1), Some(saved.clone()));
        assert_eq!(r.get(&key(0), SENT_COPY_TTL), None);
        // Replacing keeps one entry.
        r.insert(key(0), Recorded::SendOutcomeUnknown, 10);
        assert_eq!(r.len(), 1);
        assert_eq!(r.get(&key(0), 11), Some(Recorded::SendOutcomeUnknown));
        for i in 1..=MAX_SENT_COPIES + 5 {
            r.insert(key(i), saved.clone(), 20);
        }
        assert_eq!(r.len(), MAX_SENT_COPIES);
        assert_eq!(r.get(&key(0), 21), None, "the oldest are dropped first");
        assert!(r.get(&key(MAX_SENT_COPIES + 5), 21).is_some());
        // Expired entries are pruned on insert.
        r.insert(key(0), saved, 20 + SENT_COPY_TTL);
        assert_eq!(r.len(), 1);
    }
}
