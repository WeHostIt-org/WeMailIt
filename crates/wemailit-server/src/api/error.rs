//! The uniform error body and the handler error type.

use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::settings::FieldError;

/// Machine-readable error codes. The UI should branch on these, not on messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// No such endpoint, or (mail routes) no such account, folder, conversation or
    /// message for the signed-in person: another person's id reads exactly like one
    /// that does not exist (404).
    NotFound,
    /// The body is not valid JSON or does not match the schema (400). `fields` names
    /// the offending field when known. Submitted values are never echoed.
    InvalidBody,
    /// The body is not `application/json` (415).
    UnsupportedMediaType,
    /// The body is larger than 64 KiB, or, for `POST
    /// /mail/accounts/{accountId}/send`, larger than `maxRequestBytes` from `GET
    /// /mail/limits` (413).
    PayloadTooLarge,
    /// The request is well-formed but some values are not acceptable (422); see
    /// `fields`.
    ValidationFailed,
    /// No valid session: sign in (401).
    Unauthenticated,
    /// Wrong email address or password, or the account cannot sign in this way (401).
    /// Deliberately the same for unknown accounts.
    InvalidCredentials,
    /// Signed in, but not allowed (403).
    Forbidden,
    /// Missing or wrong `X-CSRF-Token`, or a cross-site request (403).
    CsrfRejected,
    /// Too many attempts, or the server is too busy checking passwords right now; see
    /// `retryAfterSeconds` and the `Retry-After` header (429).
    RateLimited,
    /// The server has not been set up yet (409).
    SetupRequired,
    /// Setup is already complete; setup endpoints refuse (409).
    SetupCompleted,
    /// No valid setup session: enter the setup code (401).
    SetupSessionRequired,
    /// Wrong setup code (401).
    InvalidSetupCode,
    /// Wrong setup code, and that was the fifth: a new code has been printed to the
    /// server log (401).
    SetupCodeReplaced,
    /// This sign-in method is turned off (403).
    MethodDisabled,
    /// The feature exists in the API but is not implemented in this version (501).
    NotAvailableYet,
    /// The change conflicts with other settings (409).
    Conflict,
    /// A sync started by this person is still running; wait for it (409).
    SyncInProgress,
    /// The mail server no longer accepts the stored mailbox password (it was
    /// probably changed). The stored password has been deleted; replace it in
    /// Settings → Mail Accounts from a WeMailIt-password session, or sign in with
    /// the new mailbox password (422; `401 unauthenticated` instead
    /// when the session itself came from Mailbox Login and was ended). Sending
    /// answers it, before anything is read or contacted, when no mailbox password
    /// is stored for the account (deleted earlier, or because the administrator
    /// changed the mail server it was checked against); nothing is deleted then.
    MailAuthenticationFailed,
    /// The mail server could not be reached or answered unexpectedly (502).
    /// Details are only in the server log.
    MailServerUnavailable,
    /// The mail server did not answer in time (504).
    MailServerTimeout,
    /// The message (or, downloading an attachment, the attachment) is larger than
    /// this server downloads, or (sending) a message or
    /// attachment is larger than the limits from `GET /mail/limits` or than the
    /// mail server accepts (413). Nothing was sent.
    MessageTooLarge,
    /// Sending: the mail server refused every recipient, so nothing was sent
    /// (422). `fields` has one entry per refused recipient: `field` is its place
    /// in the request (`to[0]`, `cc[1]`, `bcc[2]` …), `code` the SMTP reply code
    /// (e.g. `"550"`) and `message` the mail server's short reason.
    RecipientsRefused,
    /// Downloading an attachment: two other downloads of this person, or as many
    /// as the server allows at once, are running; nothing was changed (429).
    /// Sending: another message of this person is being sent, the server is
    /// sending as many messages as it allows at once, or the mail connections are
    /// busy (429). Nothing was sent by this request; retrying it with the same
    /// idempotency key after `retryAfterSeconds` is safe.
    MailBusy,
    /// Changing mail: the mail server refuses the change for good — the folder
    /// is read-only, your mailbox lacks the permission, or the server cannot move
    /// messages safely (it supports neither `MOVE` nor `UIDPLUS`). Nothing was
    /// changed; retrying does not help (422).
    MailActionRefused,
    /// Tags: the mail server opened the folder read-only, so no tag can be put
    /// on or taken off there (422). Nothing was changed; retrying does not
    /// help. `GET /mail/folders/{folderId}/tag-rules` says `readOnly` from
    /// then on (the tag menu's Read-Only Folder state).
    FolderReadOnly,
    /// Sending: the connection to the mail server broke after the whole message
    /// was handed over, so it **may have been sent** (502). Do not send it again:
    /// repeating the request with the same idempotency key returns this answer
    /// again and never sends.
    SendOutcomeUnknown,
    /// Sending: the outgoing mail server rejected the sign-in (SMTP `535`), so
    /// nothing was sent (422). Unlike `mail_authentication_failed`, the stored
    /// password is kept and no session is ended: the outgoing server may require a
    /// permission the mailbox password alone does not give. A temporary failure
    /// (`454` and other `4xx`, `534`) is `mail_server_unavailable` instead.
    SendSignInRejected,
    /// Two-step verification: the code or recovery code is not right (422). The
    /// same answer for every kind of wrong code. Counts towards the account's
    /// lock (`rate_limited` after 5 in a row).
    InvalidCode,
    /// Two-step verification: the code is right but was already used; wait for
    /// the next one (422). Counts towards the lock like a wrong code.
    CodeAlreadyUsed,
    /// This change needs a fresh "Confirm It Is You" (`POST /account/confirm`)
    /// in this session (403).
    ConfirmRequired,
    /// Changing the person's own authenticator app or recovery codes needs a
    /// code or recovery code typed into "Confirm It Is You" in this session in
    /// the last 5 minutes (403); nothing else confirms it.
    ConfirmCodeRequired,
    /// Two-step verification: the request does not fit the sign-in's current
    /// stage, or no set-up was started (409).
    WrongStep,
    /// Two-step verification cannot be turned off: the policy requires it for
    /// this person (403).
    TwoStepRequired,
    /// This sign-in (Mailbox Login) opens only some of the person's mail
    /// accounts, so it cannot change what applies to all of them, such as how
    /// often their mail syncs by itself (403). Sign in with the WeMailIt
    /// password, or with Mailbox Login of an account at the same mail server
    /// as all the others.
    PartialMailAccess,
    /// Filters: the mail server's filter service (ManageSieve) failed: it
    /// could not be reached securely (a certificate, the connection policy),
    /// refused a request, answered something unusable (502), or did not answer
    /// in time (504). `message` says which in WeMailIt's words, never the
    /// server's. Nothing was saved. A server without a filter service, and one
    /// that refuses the sign-in for filters, are not errors (see the filters
    /// `status`).
    FilterServiceFailed,
    /// Drafts: the account has no Drafts folder (none marked `\Drafts`, none
    /// named "Drafts", none chosen), so nothing was saved (409). Ask the person
    /// once: Create Drafts Folder or Choose A Folder (`POST
    /// /mail/accounts/{accountId}/drafts-folder`). WeMailIt never makes one
    /// without being asked.
    DraftsFolderMissing,
    /// Drafts: the mail server refused to store the draft because the mailbox
    /// is full (507). Nothing was saved there; keep the text on the device.
    MailboxFull,
    /// Mailcow control: no Mailcow connection is saved (409). Set one up under
    /// Administration · Mailcow · Connection.
    MailcowNotSetUp,
    /// Mailcow control: Allow Changes From WeMailIt is off, so nothing was sent
    /// to Mailcow (409).
    MailcowChangesOff,
    /// Mailcow control: the saved key is read-only; Mailcow refuses changes
    /// with it (409). Nothing was changed.
    MailcowReadOnlyKey,
    /// Mailcow control: Mailcow refused the API key (wrong key, or one that
    /// does not allow WeMailIt's address). Nothing is sent with the saved key
    /// again until an administrator tests it or saves another (409). `message`
    /// says which.
    MailcowKeyRefused,
    /// Mailcow control: Mailcow refused recent keys several times, so WeMailIt
    /// sends nothing to Mailcow for a while to stay far from Mailcow's ban of
    /// its address (429, with `retryAfterSeconds`).
    MailcowPaused,
    /// Mailcow control: Mailcow could not be reached, its certificate could not
    /// be verified, it answered with a redirect, too much, or something that is
    /// not Mailcow's API (502), or did not answer in time (504). For a change:
    /// nothing was sent. `message` says which in WeMailIt's words.
    MailcowUnreachable,
    /// Mailcow control: Mailcow answered and refused the change (422). Nothing
    /// was changed. `message` is Mailcow's reason in WeMailIt's words.
    MailcowRefused,
    /// Mailcow control: the connection broke after the change was sent, so it
    /// **may have been made** (502). Read the item again before trying again.
    MailcowOutcomeUnknown,
    /// Passkeys: the challenge is gone (expired after 5 minutes, used, replaced
    /// by a newer one, or the server restarted). Fetch a new one and try again
    /// without telling the person; this never counts as a failed sign-in (409).
    ChallengeExpired,
    /// Passkeys: passkeys and security keys cannot be used here: the public
    /// address is not `https`, or the administrator turned this use off (409).
    PasskeysUnavailable,
    /// Passkeys: the key's answer could not be checked or the key cannot be
    /// used for this (422). One answer for every reason; the reason is only in
    /// the audit log.
    KeyRefused,
    /// The server is busy or its database cannot be reached for a moment (503,
    /// on any route, without being listed there, like `internal`). Wait
    /// `retryAfterSeconds` (also the `Retry-After` header) and try again. As
    /// with `internal`, a change may have been partly made: read the item again
    /// before repeating it. Details are only in the server log.
    ServerBusy,
    /// Something went wrong on the server (500). Details are only in the server log.
    Internal,
}

/// Error body returned by every API endpoint.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    /// Machine-readable error code.
    pub code: ErrorCode,
    /// Human-readable message.
    pub message: String,
    /// Field-level problems (`validation_failed`, sometimes `invalid_body`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<FieldError>>,
    /// Seconds to wait before retrying (`rate_limited`, `server_busy` and the
    /// other answers that say so).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<i64>,
}

/// The error type of every handler.
#[derive(Debug)]
pub enum AppError {
    /// An error the client should see.
    Api {
        /// HTTP status.
        status: StatusCode,
        /// The body.
        body: ApiError,
    },
    /// An unexpected failure. Logged; the client sees a generic 500.
    Internal(anyhow::Error),
}

impl AppError {
    /// An error with a status, code and message.
    pub fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Api {
            status,
            body: ApiError {
                code,
                message: message.into(),
                fields: None,
                retry_after_seconds: None,
            },
        }
    }

    /// 422 with field errors.
    pub fn validation(fields: Vec<FieldError>) -> Self {
        Self::Api {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: ApiError {
                code: ErrorCode::ValidationFailed,
                message: "Some values need attention.".to_owned(),
                fields: Some(fields),
                retry_after_seconds: None,
            },
        }
    }

    /// 429 with a retry hint.
    pub fn rate_limited(retry_after: i64) -> Self {
        Self::Api {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: ApiError {
                code: ErrorCode::RateLimited,
                message: "Too many attempts. Wait and try again.".to_owned(),
                fields: None,
                retry_after_seconds: Some(retry_after.max(1)),
            },
        }
    }

    /// 401 `unauthenticated`.
    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "Sign in to continue.",
        )
    }

    /// 401 `invalid_credentials`, identical for every cause.
    pub fn invalid_credentials() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::InvalidCredentials,
            "The email address or password is incorrect.",
        )
    }

    /// 403 `csrf_rejected`.
    pub fn csrf() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::CsrfRejected,
            "The request was refused because it did not come from this site. Reload the page and try again.",
        )
    }

    /// 409 `setup_completed`.
    pub fn setup_completed() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::SetupCompleted,
            "This server is already set up.",
        )
    }

    /// 422 `invalid_code`, identical for every wrong code.
    pub fn invalid_code() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::InvalidCode,
            "That code is not right.",
        )
    }

    /// 422 `code_already_used`.
    pub fn code_already_used() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::CodeAlreadyUsed,
            "That code was already used. Wait for the next one.",
        )
    }

    /// 403 `confirm_required`.
    pub fn confirm_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::ConfirmRequired,
            "Confirm it is you first.",
        )
    }

    /// 403 `confirm_code_required`.
    pub fn confirm_code_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::ConfirmCodeRequired,
            "Enter a code from your authenticator app, or a recovery code, first.",
        )
    }

    /// 409 `wrong_step`.
    pub fn wrong_step() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::WrongStep,
            "This step does not fit the sign-in's current stage. Reload the page.",
        )
    }

    /// 409 `challenge_expired`.
    pub fn challenge_expired() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::ChallengeExpired,
            "That took too long. Try again.",
        )
    }

    /// 409 `passkeys_unavailable`.
    pub fn passkeys_unavailable() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::PasskeysUnavailable,
            "Passkeys and security keys cannot be used here.",
        )
    }

    /// 422 `key_refused`, identical for every reason.
    pub fn key_refused() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::KeyRefused,
            "That key could not be checked.",
        )
    }

    /// 409 `setup_required`.
    pub fn setup_required() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::SetupRequired,
            "This server has not been set up yet.",
        )
    }

    /// 503 `server_busy` with [`SERVER_BUSY_RETRY_AFTER`]: the same answer for a
    /// busy and an unreachable database, so nothing about the cause shows.
    pub fn server_busy() -> Self {
        Self::Api {
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: ApiError {
                code: ErrorCode::ServerBusy,
                message: "The server is busy right now. Wait a moment and try again.".to_owned(),
                fields: None,
                retry_after_seconds: Some(SERVER_BUSY_RETRY_AFTER),
            },
        }
    }

    /// An [`AppError::Internal`] whose cause is a busy or unreachable server
    /// database becomes [`AppError::server_busy`] (logged as a warning);
    /// everything else is returned as it is.
    #[must_use]
    pub fn calm(self) -> Self {
        match self {
            Self::Internal(err) if database_unavailable(&err) => {
                tracing::warn!(error = %format!("{err:#}"), "request refused: database busy or unreachable");
                Self::server_busy()
            }
            other => other,
        }
    }
}

/// Seconds a `503 server_busy` asks the client to wait. A call has already
/// waited up to [`crate::store::CALL_WAIT`] for the connection, and an
/// unreachable database is tried again after [`crate::store::CONNECT_BACKOFF`].
pub const SERVER_BUSY_RETRY_AFTER: i64 = 5;

/// Whether `err` (or anything it wraps) is a
/// [`crate::store::DatabaseUnavailable`].
pub fn database_unavailable(err: &anyhow::Error) -> bool {
    err.chain()
        .any(<dyn std::error::Error>::is::<crate::store::DatabaseUnavailable>)
}

impl From<crate::password::HashError> for AppError {
    fn from(err: crate::password::HashError) -> Self {
        match err {
            crate::password::HashError::Busy => Self::Api {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: ApiError {
                    code: ErrorCode::RateLimited,
                    message: "The server is busy. Wait a moment and try again.".to_owned(),
                    fields: None,
                    retry_after_seconds: Some(crate::password::BUSY_RETRY_AFTER),
                },
            },
            crate::password::HashError::Failed(e) => Self::Internal(e),
        }
    }
}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        // Answered `503 server_busy` (see [`AppError::calm`]) when the response
        // is made, so an `Internal` built any other way is answered alike.
        Self::Internal(err)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self.calm() {
            Self::Api { status, body } => {
                let retry = body.retry_after_seconds;
                let mut res = (status, Json(body)).into_response();
                if let Some(secs) = retry {
                    if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                        res.headers_mut().insert(header::RETRY_AFTER, v);
                    }
                }
                res
            }
            Self::Internal(err) => {
                // Errors built in this crate never include secrets or request bodies.
                tracing::error!(error = %format!("{err:#}"), "request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiError {
                        code: ErrorCode::Internal,
                        message: "Something went wrong on the server.".to_owned(),
                        fields: None,
                        retry_after_seconds: None,
                    }),
                )
                    .into_response()
            }
        }
    }
}

/// Handler result.
pub type ApiResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DatabaseUnavailable;
    use anyhow::Context as _;
    use http_body_util::BodyExt as _;

    async fn answer(err: AppError) -> (StatusCode, Option<String>, serde_json::Value) {
        let res = err.into_response();
        let status = res.status();
        let retry = res
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_owned());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, retry, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_busy_or_unreachable_database_answers_503_server_busy() {
        let causes = [
            anyhow::Error::from(DatabaseUnavailable::Busy),
            anyhow::Error::from(DatabaseUnavailable::Unreachable),
            // Wrapped in context by a store function, or by a handler.
            Err::<(), _>(DatabaseUnavailable::Busy)
                .context("could not read the session")
                .unwrap_err(),
            Err::<(), _>(anyhow::Error::from(DatabaseUnavailable::Unreachable))
                .context("loading settings")
                .context("GET /settings")
                .unwrap_err(),
        ];
        let mut bodies = Vec::new();
        for cause in causes {
            let shown = format!("{cause:#}");
            let (status, retry, body) = answer(AppError::from(cause)).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{shown}");
            assert_eq!(retry.as_deref(), Some("5"), "{shown}");
            assert_eq!(body["code"], "server_busy", "{shown}");
            assert_eq!(body["retryAfterSeconds"], SERVER_BUSY_RETRY_AFTER);
            let text = body.to_string().to_lowercase();
            // Nothing of the cause shows: not the database, not the context.
            for hidden in ["database", "session", "settings", "unreachable", "postgres"] {
                assert!(!text.contains(hidden), "{hidden} in {text}");
            }
            bodies.push(body);
        }
        // Busy and unreachable read exactly alike.
        assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
        assert_eq!(
            bodies[0]["message"],
            "The server is busy right now. Wait a moment and try again."
        );
    }

    #[tokio::test]
    async fn every_other_failure_still_answers_500_internal() {
        for cause in [
            anyhow::anyhow!("a broken query"),
            // Only the type counts, not words that look like it.
            anyhow::anyhow!("the server database is busy; try again in a moment"),
        ] {
            let (status, retry, body) = answer(AppError::from(cause)).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(retry, None);
            assert_eq!(body["code"], "internal");
            assert!(body.get("retryAfterSeconds").is_none());
        }
    }

    #[test]
    fn calm_leaves_answers_that_are_not_internal_alone() {
        let AppError::Api { status, body } = AppError::setup_required().calm() else {
            panic!("an Api error stays one");
        };
        assert_eq!(
            (status, body.code),
            (StatusCode::CONFLICT, ErrorCode::SetupRequired)
        );
        assert!(matches!(
            AppError::Internal(anyhow::anyhow!("x")).calm(),
            AppError::Internal(_)
        ));
        assert!(database_unavailable(&anyhow::Error::from(
            DatabaseUnavailable::Busy
        )));
    }
}
