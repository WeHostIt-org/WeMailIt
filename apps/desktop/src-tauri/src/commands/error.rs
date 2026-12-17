//! The error every command rejects with, and how engine errors map to it.
//!
//! The shape is the server's `ApiError` body (`api/openapi.json`: `code`,
//! `message`, `fields`, `retryAfterSeconds`) plus `status`, the HTTP status the
//! server answers in the same case. The web client's Tauri client hands
//! `{status, body}` to the same functions that read the server's answers
//! (`web/src/api/http.ts`), so the UI shows the same texts and makes the same
//! decisions (retry with the same idempotency key, "may have been sent", …) on
//! the desktop as in the browser.
//!
//! The mapping follows the server's (`crates/wemailit-server/src/api/mail.rs`
//! `mail_error`, `mail_actions.rs` `action_error`, `send.rs` `send_error`):
//! fixed texts only, never the mail server's, a path or a secret. The one
//! exception is the same as on the server: a refused mail action carries the
//! engine's fixed text (`mail_action_refused`), and refused recipients carry the
//! engine's sanitised short reason per recipient.
//!
//! Differences from the server: no `401`/`403` (there is no session), and a
//! rejected stored password is `422 mail_authentication_failed` without deleting
//! the password (the person enters a new one with `account_change_password`).

use serde::Serialize;
use wemailit_core::{ErrorCode as MailCode, MailError};

/// The server's `ErrorCode` values the desktop commands use (a subset of the
/// contract's enum; the contract test checks each against it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Unknown, someone else's or malformed id (never distinguished).
    NotFound,
    /// The arguments could not be read (wrong types, unknown fields).
    InvalidBody,
    /// The arguments are larger than the command accepts.
    PayloadTooLarge,
    /// A field is invalid; see `fields`.
    ValidationFailed,
    /// A rate limit; see `retryAfterSeconds`.
    RateLimited,
    /// A sync is already running.
    SyncInProgress,
    /// The request was overtaken (an account check that was stopped).
    Conflict,
    /// The mail server rejected the stored password.
    MailAuthenticationFailed,
    /// The mail server could not be reached or answered badly.
    MailServerUnavailable,
    /// The mail server did not answer in time.
    MailServerTimeout,
    /// Too large to download or send.
    MessageTooLarge,
    /// Every recipient was refused; nothing was sent.
    RecipientsRefused,
    /// Too many at once; retry (a send with the same idempotency key).
    MailBusy,
    /// The mail server refuses the change for good.
    MailActionRefused,
    /// Tags: the mail server opens the folder read-only.
    FolderReadOnly,
    /// The message may have been sent.
    SendOutcomeUnknown,
    /// The outgoing server refused the sign-in.
    SendSignInRejected,
    /// The account's filter service (ManageSieve) could not be reached
    /// securely, refused a request, or answered unexpectedly or not in time.
    FilterServiceFailed,
    /// The account has no Drafts folder; nothing was saved.
    DraftsFolderMissing,
    /// The mailbox is full; the draft was not saved on the mail server.
    MailboxFull,
    /// A linked app is locked: no mail, account or attachment command
    /// answers (`403`, as the server refuses mail to a session that may not
    /// open it).
    Forbidden,
    /// Desktop only, for the WeMailIt server commands (`link_*`, no server
    /// route): the WeMailIt server could not be reached or did not answer
    /// as the contract says.
    ServerUnreachable,
    /// The `link_*` commands: the WeMailIt server answered `503` (its
    /// database is busy for a moment). Not "cannot reach": try again soon.
    ServerBusy,
    /// Something went wrong inside WeMailIt.
    Internal,
}

impl ErrorCode {
    /// The code as sent (for the log).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::InvalidBody => "invalid_body",
            Self::PayloadTooLarge => "payload_too_large",
            Self::ValidationFailed => "validation_failed",
            Self::RateLimited => "rate_limited",
            Self::SyncInProgress => "sync_in_progress",
            Self::Conflict => "conflict",
            Self::MailAuthenticationFailed => "mail_authentication_failed",
            Self::MailServerUnavailable => "mail_server_unavailable",
            Self::MailServerTimeout => "mail_server_timeout",
            Self::MessageTooLarge => "message_too_large",
            Self::RecipientsRefused => "recipients_refused",
            Self::MailBusy => "mail_busy",
            Self::MailActionRefused => "mail_action_refused",
            Self::FolderReadOnly => "folder_read_only",
            Self::SendOutcomeUnknown => "send_outcome_unknown",
            Self::SendSignInRejected => "send_sign_in_rejected",
            Self::FilterServiceFailed => "filter_service_failed",
            Self::DraftsFolderMissing => "drafts_folder_missing",
            Self::MailboxFull => "mailbox_full",
            Self::Forbidden => "forbidden",
            Self::ServerUnreachable => "server_unreachable",
            Self::ServerBusy => "server_busy",
            Self::Internal => "internal",
        }
    }
}

/// One problem with one field (the contract's `FieldError`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    /// Path of the field, e.g. `to[0].address`.
    pub field: String,
    /// Machine-readable reason, e.g. `required`, `invalid`.
    pub code: String,
    /// Fixed explanation.
    pub message: String,
}

/// What a command rejects with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    /// The HTTP status the server answers in the same case.
    pub status: u16,
    /// Machine-readable code.
    pub code: ErrorCode,
    /// Fixed text.
    pub message: String,
    /// Field problems (`validation_failed`, `recipients_refused`,
    /// `message_too_large`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<FieldError>>,
    /// Seconds to wait (`rate_limited`, `mail_busy`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<i64>,
}

/// `Retry-After` of `mail_busy`, in seconds (the server's).
pub const MAIL_BUSY_RETRY_SECONDS: i64 = 5;

/// The text of `503 server_busy`, word for word the server's
/// (`crates/wemailit-server/src/api/error.rs`) and the web's `SERVER_BUSY`.
pub const SERVER_BUSY_TEXT: &str = "The server is busy right now. Wait a moment and try again.";

/// `Retry-After` of `server_busy` when the server did not say (the server's
/// own value).
pub const SERVER_BUSY_RETRY_SECONDS: u64 = 5;

impl CommandError {
    /// An error with fixed text and nothing else.
    pub fn new(status: u16, code: ErrorCode, message: &str) -> Self {
        Self {
            status,
            code,
            message: message.to_owned(),
            fields: None,
            retry_after_seconds: None,
        }
    }

    /// `404 not_found`: unknown, someone else's and malformed ids alike.
    pub fn not_found() -> Self {
        Self::new(404, ErrorCode::NotFound, "Not found.")
    }

    /// `400 invalid_body`: arguments of the wrong form (the detail is not
    /// echoed).
    pub fn invalid_body() -> Self {
        Self::new(
            400,
            ErrorCode::InvalidBody,
            "The request could not be read.",
        )
    }

    /// `413 payload_too_large`.
    pub fn payload_too_large() -> Self {
        Self::new(
            413,
            ErrorCode::PayloadTooLarge,
            "The request is larger than WeMailIt accepts.",
        )
    }

    /// `422 validation_failed` with one field problem.
    pub fn problem(field: &str, code: &str, message: &str) -> Self {
        Self::validation(vec![FieldError {
            field: field.to_owned(),
            code: code.to_owned(),
            message: message.to_owned(),
        }])
    }

    /// `422 validation_failed` with these problems.
    pub fn validation(fields: Vec<FieldError>) -> Self {
        Self {
            fields: Some(fields),
            ..Self::new(
                422,
                ErrorCode::ValidationFailed,
                "Some fields are not valid.",
            )
        }
    }

    /// `429 rate_limited`.
    pub fn rate_limited(retry_after: u64) -> Self {
        Self {
            retry_after_seconds: Some(i64::try_from(retry_after.max(1)).unwrap_or(i64::MAX)),
            ..Self::new(
                429,
                ErrorCode::RateLimited,
                "Too many attempts. Wait and try again.",
            )
        }
    }

    /// `429 mail_busy` with `message`.
    pub fn mail_busy(message: &str) -> Self {
        Self::mail_busy_for(message, None)
    }

    /// `429 mail_busy` with `message` and the real wait in seconds
    /// (`MAIL_BUSY_RETRY_SECONDS` when not known), as the server's.
    pub fn mail_busy_for(message: &str, seconds: Option<u64>) -> Self {
        Self {
            retry_after_seconds: Some(seconds.map_or(MAIL_BUSY_RETRY_SECONDS, |s| {
                i64::try_from(s).unwrap_or(i64::MAX).max(1)
            })),
            ..Self::new(429, ErrorCode::MailBusy, message)
        }
    }

    /// `409 sync_in_progress`.
    pub fn sync_in_progress() -> Self {
        Self::new(
            409,
            ErrorCode::SyncInProgress,
            "A sync is already running. Wait for it to finish.",
        )
    }

    /// `500 internal`.
    pub fn internal() -> Self {
        Self::new(
            500,
            ErrorCode::Internal,
            "Something went wrong in WeMailIt.",
        )
    }

    /// `403 forbidden`: this linked app is locked (`crate::server_link`).
    pub fn locked() -> Self {
        Self::new(
            403,
            ErrorCode::Forbidden,
            "This app is locked. The mail on this computer is locked, not deleted.",
        )
    }

    /// `409 conflict` with `message`.
    pub fn conflict(message: &str) -> Self {
        Self::new(409, ErrorCode::Conflict, message)
    }

    /// `502 server_unreachable` with `message` (the `link_*` commands).
    pub fn server_unreachable(message: &str) -> Self {
        Self::new(502, ErrorCode::ServerUnreachable, message)
    }

    /// `503 server_busy` (the `link_*` commands): the WeMailIt server
    /// answered that it is busy for a moment, with its `Retry-After`
    /// ([`SERVER_BUSY_RETRY_SECONDS`] when it gave none).
    pub fn server_busy(retry_after: Option<u64>) -> Self {
        let seconds = retry_after
            .unwrap_or(SERVER_BUSY_RETRY_SECONDS)
            .clamp(1, 3600);
        Self {
            retry_after_seconds: Some(i64::try_from(seconds).unwrap_or(3600)),
            ..Self::new(503, ErrorCode::ServerBusy, SERVER_BUSY_TEXT)
        }
    }

    /// `500 internal`: the mail engine did not start (the start-up status says
    /// why; the UI does not call mail commands then).
    pub fn engine_not_running() -> Self {
        Self::new(500, ErrorCode::Internal, "The mail engine is not running.")
    }
}

/// Maps an engine error (the server's `mail_error`).
pub fn mail_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::NotFound => CommandError::not_found(),
        MailCode::InvalidInput => CommandError::new(
            422,
            ErrorCode::ValidationFailed,
            "The request could not be carried out with these settings.",
        ),
        MailCode::AuthenticationFailed => CommandError::new(
            422,
            ErrorCode::MailAuthenticationFailed,
            "The mail server did not accept the stored mailbox password.",
        ),
        MailCode::TooLarge => CommandError::new(
            413,
            ErrorCode::MessageTooLarge,
            "This message is larger than WeMailIt downloads.",
        ),
        MailCode::Busy => CommandError {
            retry_after_seconds: Some(5),
            ..CommandError::new(
                429,
                ErrorCode::RateLimited,
                "The mail server connection is busy. Wait a moment and try again.",
            )
        },
        MailCode::Timeout => CommandError::new(
            504,
            ErrorCode::MailServerTimeout,
            "The mail server did not answer in time.",
        ),
        MailCode::ConnectionFailed | MailCode::ServerRejected | MailCode::OutcomeUnknown => {
            CommandError::new(
                502,
                ErrorCode::MailServerUnavailable,
                "The mail server could not be reached or did not answer as expected.",
            )
        }
        _ => CommandError::internal(),
    }
}

/// Maps an engine error of a mail action (the server's `action_error`).
pub fn action_error(err: &MailError) -> CommandError {
    match err.code {
        // Engine texts only (no server or message data): safe to show.
        MailCode::InvalidInput => {
            let field = match err.field {
                Some("target") => "target",
                Some("change") => "seen",
                Some("folder") => "folderId",
                _ => "messageIds",
            };
            CommandError::problem(field, "invalid", &err.message)
        }
        MailCode::Refused => CommandError::new(422, ErrorCode::MailActionRefused, &err.message),
        _ => mail_error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_error(code: MailCode, message: &str) -> MailError {
        MailError {
            retry_after: None,
            picture: None,
            code,
            message: message.to_owned(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        }
    }

    #[test]
    fn engine_errors_map_like_the_server() {
        let secret = "mail.example.org said: 535 password hunter2 wrong at C:\\Users";
        for (code, status, wire) in [
            (MailCode::NotFound, 404, "not_found"),
            (MailCode::InvalidInput, 422, "validation_failed"),
            (
                MailCode::AuthenticationFailed,
                422,
                "mail_authentication_failed",
            ),
            (MailCode::TooLarge, 413, "message_too_large"),
            (MailCode::Busy, 429, "rate_limited"),
            (MailCode::Timeout, 504, "mail_server_timeout"),
            (MailCode::ConnectionFailed, 502, "mail_server_unavailable"),
            (MailCode::ServerRejected, 502, "mail_server_unavailable"),
            (MailCode::OutcomeUnknown, 502, "mail_server_unavailable"),
            (MailCode::Internal, 500, "internal"),
            (MailCode::Refused, 500, "internal"),
        ] {
            let mapped = mail_error(&engine_error(code, secret));
            assert_eq!(mapped.status, status, "{code:?}");
            assert_eq!(mapped.code.as_str(), wire, "{code:?}");
            let json = serde_json::to_string(&mapped).unwrap();
            assert!(!json.contains("hunter2"), "{json}");
            assert!(!json.contains("mail.example.org"), "{json}");
            assert!(!json.contains("Users"), "{json}");
        }
        assert_eq!(
            mail_error(&engine_error(MailCode::Busy, "x")).retry_after_seconds,
            Some(5)
        );
    }

    #[test]
    fn action_errors_keep_the_engine_text_only_for_refusals() {
        let refused = action_error(&engine_error(
            MailCode::Refused,
            "This folder is read-only.",
        ));
        assert_eq!(refused.status, 422);
        assert_eq!(refused.code, ErrorCode::MailActionRefused);
        assert_eq!(refused.message, "This folder is read-only.");

        let invalid = action_error(&engine_error(
            MailCode::InvalidInput,
            "This account has no Archive folder.",
        ));
        assert_eq!(invalid.code, ErrorCode::ValidationFailed);
        let fields = invalid.fields.unwrap();
        assert_eq!(fields[0].field, "messageIds");
        assert_eq!(fields[0].message, "This account has no Archive folder.");

        let gone = action_error(&engine_error(
            MailCode::NotFound,
            "The folder was not found.",
        ));
        assert_eq!(gone, CommandError::not_found());
    }

    #[test]
    fn the_wire_shape_has_status_and_camel_case_and_omits_empty_fields() {
        let json = serde_json::to_value(CommandError::rate_limited(0)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "status": 429,
                "code": "rate_limited",
                "message": "Too many attempts. Wait and try again.",
                "retryAfterSeconds": 1
            })
        );
        let json =
            serde_json::to_value(CommandError::problem("q", "required", "Enter it.")).unwrap();
        assert_eq!(json["fields"][0]["field"], "q");
        assert!(json.get("retryAfterSeconds").is_none());
    }

    #[test]
    fn server_busy_is_the_servers_503_with_its_words_and_wait() {
        assert_eq!(
            serde_json::to_value(CommandError::server_busy(None)).unwrap(),
            serde_json::json!({
                "status": 503,
                "code": "server_busy",
                "message": "The server is busy right now. Wait a moment and try again.",
                "retryAfterSeconds": 5
            })
        );
        assert_eq!(
            CommandError::server_busy(Some(9)).retry_after_seconds,
            Some(9)
        );
        assert_eq!(
            CommandError::server_busy(Some(0)).retry_after_seconds,
            Some(1)
        );
        assert_eq!(
            CommandError::server_busy(Some(u64::MAX)).retry_after_seconds,
            Some(3600)
        );
    }
}
