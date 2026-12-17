//! Errors: the detailed internal [`Error`] and the client-safe [`MailError`].
//!
//! - [`Error`] carries everything needed to diagnose a failure: store, IO and TLS
//!   detail, addresses, server text. It is for **logs** (and for the host's start-up
//!   code, e.g. [`Engine::open`](crate::Engine::open)). Never show it to an end
//!   user of a shared server.
//! - [`MailError`] is what [`OwnerHandle`](crate::OwnerHandle) operations return: a
//!   stable [`ErrorCode`] and a message that may be shown to the end user. It never
//!   contains store, IO or TLS detail, internal addresses, or server text, except a
//!   short sanitised reason for authentication failures and refused recipients.
//!   The handle logs the detailed error when it builds a `MailError`.
//!
//! Error messages must never contain secrets. Text that comes from a server is
//! passed through `server_text` (logs) or `short_reason` (clients), which strip
//! control characters and truncate it.

use serde::{Deserialize, Serialize};

use crate::model::RejectedRecipient;

/// Convenience alias for results returned by the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Detailed errors produced by the WeMailIt engine, for logs. See the module docs.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A configuration value failed validation.
    #[error("invalid configuration: {field}: {reason}")]
    InvalidConfig {
        /// Name of the offending field, e.g. `imap.port`.
        field: &'static str,
        /// Human-readable explanation (engine text, no user or server data).
        reason: String,
    },

    /// A network or file operation failed.
    #[error("{context}: {message}")]
    Io {
        /// What the engine was doing, e.g. `connecting to the IMAP server`.
        context: &'static str,
        /// The underlying error.
        message: String,
    },

    /// The TLS handshake or certificate verification failed.
    #[error("TLS error: {0}")]
    Tls(String),

    /// Setting up TLS failed, with the reason told apart. Only connectors made
    /// for Detect Settings report this (`with_typed_tls_failures`); every
    /// other connection reports [`Error::Tls`].
    #[error("TLS error: {message}")]
    TlsSetup {
        /// Why it failed.
        problem: TlsProblem,
        /// What the TLS library said (for logs only).
        message: String,
    },

    /// The engine refused a connection because it would not be secure, e.g. a server
    /// that does not offer STARTTLS, or an unencrypted transport.
    #[error("insecure connection refused: {0}")]
    Insecure(String),

    /// The [`ConnectPolicy`](crate::ConnectPolicy) refused the connection.
    #[error("connection refused by policy: {0}")]
    PolicyDenied(String),

    /// Connecting to a mail server failed: name resolution, the policy, TCP, TLS,
    /// STARTTLS or the greeting. `source` says which (for logs only).
    #[error("connecting to the {server} server failed: {source}")]
    Connect {
        /// `IMAP` or `SMTP`.
        server: &'static str,
        /// What went wrong.
        source: Box<Error>,
    },

    /// The server did not answer in time.
    #[error("timed out while {0}")]
    Timeout(&'static str),

    /// The server sent something the engine could not understand.
    #[error("IMAP protocol error: {0}")]
    Protocol(String),

    /// The server rejected the credentials.
    #[error("authentication failed: {0}")]
    AuthenticationFailed(String),

    /// The IMAP server rejected the credentials with `NO [AUTHENTICATIONFAILED]`
    /// (RFC 5530): it says plainly that the user name or password is wrong.
    /// Reported exactly like [`Error::AuthenticationFailed`]; only
    /// [`MailError::auth`] tells the two apart (see [`AuthDetail`]).
    #[error("authentication failed: {0}")]
    CredentialsRefused(String),

    /// The server could not check the credentials right now: a temporary outage or
    /// a problem on the server (IMAP `NO [UNAVAILABLE]`, `[SERVERBUG]`,
    /// `[CONTACTADMIN]`, `BAD`, `LOGINDISABLED` without a usable mechanism; SMTP
    /// `4xx`, `534`). Not a wrong password: stored passwords are kept.
    #[error("authentication unavailable: {0}")]
    AuthUnavailable(String),

    /// The server answered a command with `NO` or `BAD`.
    ///
    /// Shown (and so logged) as the command name and the response code only: the
    /// server's text may name a mailbox or other mail data, so it is kept in
    /// `reason` for programs and tests but never displayed.
    #[error("IMAP {command} failed{}", .code.as_deref().map_or_else(String::new, |c| format!(" [{c}]")))]
    CommandFailed {
        /// The command name, e.g. `SELECT`.
        command: &'static str,
        /// The response code (`NONEXISTENT`, `SERVERBUG`, …), if the server sent one.
        code: Option<String>,
        /// The server's explanation (sanitised). Never displayed or logged.
        reason: String,
    },

    /// The local store failed.
    #[error("local store error: {0}")]
    Store(String),

    /// The requested object does not exist in the local store, or belongs to
    /// another owner (the two are never distinguished).
    #[error("{what} {id} not found")]
    NotFound {
        /// Kind of object, e.g. `folder`.
        what: &'static str,
        /// Its id.
        id: i64,
    },

    /// No password is stored for the account.
    #[error("no password stored for account {0}")]
    MissingSecret(i64),

    /// The secret store failed.
    #[error("secret store error: {0}")]
    SecretStore(String),

    /// A message could not be parsed.
    #[error("could not parse message: {0}")]
    Mime(String),

    /// An internal task failed (for example a background task panicked).
    #[error("internal error: {0}")]
    Internal(String),

    /// A message to send is invalid, for example an address with a line break in it
    /// (which could inject headers), or no recipients. Nothing was sent.
    #[error("invalid message: {field}: {reason}")]
    InvalidDraft {
        /// The offending part of the draft, e.g. `to` or `attachments.filename`.
        field: &'static str,
        /// Human-readable explanation (engine text).
        reason: String,
    },

    /// Entries of [`crate::Draft::forward_attachments`] the original does not
    /// have as a forwardable file, that are named twice, or that are over the
    /// attachment size limit, by their place in the list. Nothing was sent.
    #[error("{} forwarded attachments refused", .0.len())]
    ForwardRefused(Vec<(usize, crate::compose::ForwardProblem)>),

    /// The SMTP server sent something the engine could not understand.
    #[error("SMTP protocol error: {0}")]
    SmtpProtocol(String),

    /// The SMTP server refused a step of the submission (not an individual
    /// recipient; those are reported per recipient).
    #[error("SMTP server rejected {stage}: {code} {reason}")]
    SmtpRejected {
        /// The step, e.g. `MAIL FROM` or `DATA`.
        stage: &'static str,
        /// The SMTP reply code, e.g. `554`.
        code: u16,
        /// The server's explanation (sanitised).
        reason: String,
    },

    /// The SMTP server refused every recipient. Nothing was sent.
    #[error("the server refused all recipients")]
    RecipientsRejected(Vec<RejectedRecipient>),

    /// The message is larger than the SMTP server accepts (its `SIZE` limit).
    /// Nothing was sent.
    #[error("message of {size} bytes exceeds the server's limit of {limit} bytes")]
    MessageTooLarge {
        /// Size of the message in bytes.
        size: u64,
        /// The server's limit in bytes.
        limit: u64,
    },

    /// The server lacks an extension the message needs (for example `SMTPUTF8` for
    /// non-ASCII addresses). Nothing was sent.
    #[error("not supported by the server: {0}")]
    Unsupported(String),

    /// A message body is larger than the engine downloads
    /// ([`EngineLimits::max_body_size`](crate::EngineLimits::max_body_size)).
    #[error("message of {size} bytes exceeds the download limit of {limit} bytes")]
    BodyTooLarge {
        /// Size of the message in bytes (as reported by the server).
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },

    /// An attachment is larger than the engine hands out
    /// ([`EngineLimits::max_attachment_download_size`](crate::EngineLimits::max_attachment_download_size)).
    #[error("attachment of {size} bytes exceeds the download limit of {limit} bytes")]
    AttachmentTooLarge {
        /// Decoded size of the attachment in bytes.
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },

    /// More of something than the engine handles (for example folders). Engine
    /// text only.
    #[error("too large: {0}")]
    TooMany(String),

    /// A fairness limit was reached or the operation is already running (engine
    /// text only). Try again later.
    #[error("busy: {0}")]
    Busy(String),

    /// The message was handed to the SMTP server completely, but the connection
    /// failed before the server confirmed it. It may or may not have been sent:
    /// **do not resend automatically.**
    #[error("message may or may not have been sent: {0}")]
    SendOutcomeUnknown(String),

    /// A mail action cannot be carried out as asked, for example a move into the
    /// folder the messages are already in, or to an Archive folder the account
    /// does not have. Nothing was changed. Engine text only.
    #[error("invalid action: {field}: {reason}")]
    InvalidAction {
        /// The offending part of the request, e.g. `target`.
        field: &'static str,
        /// End-user explanation (engine text, a complete sentence).
        reason: String,
    },

    /// The mail server refuses the change: the folder is read-only
    /// (`[READ-ONLY]`), the user lacks the right (`[NOPERM]`), the server cannot
    /// do it (`[CANNOT]`), or it lacks what a safe move needs (neither `MOVE` nor
    /// `UIDPLUS`). Engine text only.
    #[error("refused: {0}")]
    Refused(String),

    /// A draft cannot be saved as asked (too large, too many files, a file of
    /// the saved copy named twice). Like [`Error::InvalidDraft`], worded for
    /// saving. Engine text only.
    #[error("draft not saved: {field}: {reason}")]
    DraftNotSaved {
        /// The offending part of the draft.
        field: &'static str,
        /// End-user explanation (engine text, lower case, no full stop).
        reason: String,
    },

    /// Files of a saved draft named to be kept
    /// ([`Draft::kept_attachments`](crate::Draft::kept_attachments)) that
    /// cannot be taken from it, by place in that list. With `copy_missing`
    /// the saved copy itself is gone (every place is listed): nothing was
    /// saved or sent, and nothing removed.
    #[error("files of the saved draft cannot be kept")]
    KeptFilesRefused {
        /// Each refused entry by its place, with the reason.
        problems: Vec<(usize, crate::compose::ForwardProblem)>,
        /// The saved copy is not there at all.
        copy_missing: bool,
    },

    /// A picture in the text ([`crate::Draft::pictures`], or with `kept`
    /// [`crate::Draft::kept_pictures`]) refused, by its place in that list.
    /// Nothing was saved or sent.
    #[error("a picture in the text was refused")]
    PictureRefused {
        /// A kept picture of the saved copy rather than a new one.
        kept: bool,
        /// Its place in the list (the count for too many).
        place: usize,
        /// Why.
        problem: crate::compose::pictures::PictureProblem,
    },

    /// A large draft saved again before the large-draft pace allows it: an
    /// automatic save within two minutes of the last, or a save the person
    /// asked for (`manual`) within ten seconds of the last such save. Try
    /// again after `retry_after`.
    #[error("a large draft was saved moments ago")]
    DraftPaced {
        /// Until the next save is allowed.
        retry_after: std::time::Duration,
        /// The pace of saves the person asked for.
        manual: bool,
    },

    /// The account has no Drafts folder: none marked `\Drafts`, none named
    /// "Drafts", none chosen. Nothing was saved; WeMailIt never makes one
    /// without being asked.
    #[error("the account has no Drafts folder")]
    DraftsFolderMissing,

    /// The draft (or message) is a scheduled message being sent from
    /// Scheduled right now: an ordinary send, save or move of it is refused,
    /// so it is never sent twice by hand (re-review E4). Nothing was done.
    #[error("the scheduled message is being sent right now")]
    ScheduledSending,

    /// The mail server refused to store the draft because the mailbox is full
    /// (`[OVERQUOTA]`, RFC 5530). Nothing was saved there.
    #[error("the mailbox is full")]
    MailboxFull,

    /// A failure of the mail server's filter service (ManageSieve), wrapping
    /// the session's error. Shown (and so logged) without any server text: a
    /// refused sign-in or command shows its kind, command and response code
    /// only (see [`Error::sieve_summary`]).
    #[error("ManageSieve: {}", .0.sieve_summary())]
    ManageSieve(Box<Error>),

    /// A failure of the mail server's calendar and contacts service (DAV,
    /// [`crate::dav`]), wrapping the session's error. Shown (and so logged)
    /// without any server text, like [`Error::ManageSieve`].
    #[error("DAV: {}", .0.sieve_summary())]
    Dav(Box<Error>),
}

impl Error {
    /// Builds an [`Error::InvalidConfig`].
    pub fn invalid_config(field: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidConfig {
            field,
            reason: reason.into(),
        }
    }

    pub(crate) fn io(context: &'static str, err: &std::io::Error) -> Self {
        Self::Io {
            context,
            message: err.to_string(),
        }
    }

    pub(crate) fn protocol(reason: impl Into<String>) -> Self {
        Self::Protocol(reason.into())
    }

    /// Wraps an error of the connect phase (see [`Error::Connect`]).
    pub(crate) fn connect(server: &'static str) -> impl FnOnce(Self) -> Self {
        move |source| match source {
            already @ Self::Connect { .. } => already,
            source => Self::Connect {
                server,
                source: Box::new(source),
            },
        }
    }

    /// The error behind an [`Error::Connect`] (tests match on it).
    #[cfg(test)]
    pub(crate) fn cause(&self) -> &Self {
        match self {
            Self::Connect { source, .. } => source,
            other => other,
        }
    }

    /// Wraps an error of a ManageSieve session (see [`Error::ManageSieve`]).
    pub(crate) fn sieve(err: Self) -> Self {
        match err {
            already @ Self::ManageSieve(_) => already,
            other => Self::ManageSieve(Box::new(other)),
        }
    }

    /// Wraps an error of a DAV session (see [`Error::Dav`]).
    pub(crate) fn dav(err: Self) -> Self {
        match err {
            already @ Self::Dav(_) => already,
            other => Self::Dav(Box::new(other)),
        }
    }

    /// How an error of a ManageSieve session reads in logs: no server text
    /// (a sign-in refusal or a refused command may quote the mailbox, a
    /// script or an address).
    pub(crate) fn sieve_summary(&self) -> String {
        match self {
            Self::AuthenticationFailed(_) | Self::CredentialsRefused(_) => {
                "the sign-in was refused".to_owned()
            }
            Self::AuthUnavailable(_) => "the sign-in cannot be checked now".to_owned(),
            Self::CommandFailed { command, code, .. } => format!(
                "{command} failed{}",
                code.as_deref()
                    .map_or_else(String::new, |c| format!(" [{}]", server_text(c)))
            ),
            Self::Protocol(_) => "the server sent a response WeMailIt could not use".to_owned(),
            Self::Connect { source, .. } => format!("connecting failed: {source}"),
            other => other.to_string(),
        }
    }

    /// Whether the connection the error happened on is unusable (the rest of a
    /// sync over it would fail too).
    pub(crate) fn breaks_connection(&self) -> bool {
        matches!(
            self,
            Self::Io { .. }
                | Self::Timeout(_)
                | Self::Tls(_)
                | Self::TlsSetup { .. }
                | Self::Connect { .. }
        )
    }
}

/// Why setting up TLS failed ([`Error::TlsSetup`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TlsProblem {
    /// The server's certificate could not be verified: untrusted, expired, for
    /// another name, or none sent.
    Certificate,
    /// The server answered, but not with TLS (plain text on a TLS port).
    NotTls,
    /// The connection broke off during the handshake, or the two sides agreed
    /// on no TLS version or cipher.
    Failed,
    /// The trust store of this machine could not be loaded, so no certificate
    /// can be checked.
    TrustStore,
}

impl From<wemailit_sql::Error> for Error {
    fn from(err: wemailit_sql::Error) -> Self {
        // The adapter's errors never carry bound values, SQL text or the
        // database's own message (beyond constraint names).
        Self::Store(err.to_string())
    }
}

/// Makes server-provided text safe to log: no control characters, at most 200
/// characters.
pub(crate) fn server_text(text: &str) -> String {
    truncate_clean(text, 200)
}

/// [`MailError::field`] of the error for an account without a Drafts folder
/// ([`ErrorCode::Refused`]): hosts answer it with their own code.
pub const DRAFTS_FOLDER_FIELD: &str = "drafts_folder";

/// [`MailError::field`] of the error for a draft or message whose scheduled
/// send is being sent right now ([`ErrorCode::Refused`]): hosts answer 409.
pub const SCHEDULED_SENDING_FIELD: &str = "scheduled_sending";

/// [`MailError::field`] of [`ErrorCode::InvalidInput`] / [`ErrorCode::TooLarge`]
/// errors about kept files of a saved draft that is there; the places are in
/// [`MailError::forward`].
pub const KEPT_FILES_FIELD: &str = "kept_attachments";

/// [`MailError::field`] of the [`ErrorCode::NotFound`] error for a saved draft
/// that is gone while files of it were to be kept; every kept place is in
/// [`MailError::forward`] (as not found).
pub const SAVED_COPY_FIELD: &str = "saved_copy";

/// [`MailError::field`] of the [`ErrorCode::Busy`] error of the large-draft
/// pace; [`MailError::retry_after`] says when to try again.
pub const DRAFT_PACE_FIELD: &str = "draft_pace";

/// [`MailError::field`] of the [`ErrorCode::Busy`] error of the pace of saves
/// the person asked for of a large draft (at most one every
/// [`MANUAL_LARGE_DRAFT_INTERVAL`](crate::MANUAL_LARGE_DRAFT_INTERVAL));
/// [`MailError::retry_after`] says when to try again.
pub const DRAFT_MANUAL_PACE_FIELD: &str = "draft_manual_pace";

/// [`MailError::field`] of the error for a draft the mail server refused
/// because the mailbox is full ([`ErrorCode::ServerRejected`]).
pub const MAILBOX_FULL_FIELD: &str = "mailbox_full";

/// Longest server-supplied reason passed to clients.
pub const MAX_REASON_CHARS: usize = 100;

/// Makes server-provided text short and safe to show a client: no control
/// characters, at most [`MAX_REASON_CHARS`] characters.
pub(crate) fn short_reason(text: &str) -> String {
    truncate_clean(text, MAX_REASON_CHARS)
}

fn truncate_clean(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out.trim().to_owned()
}

/// Stable category of a [`MailError`], for programs (HTTP status, UI handling).
/// Serialised in `snake_case`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// The account, folder, conversation or message does not exist, or belongs to
    /// someone else (never distinguished).
    NotFound,
    /// The request is invalid (settings, draft, idempotency key …).
    InvalidInput,
    /// The mail server refused the credentials, or none are stored.
    AuthenticationFailed,
    /// The mail server could not be reached securely (for any reason, including
    /// the connection policy).
    ConnectionFailed,
    /// The mail server refused the request or answered something unusable.
    ServerRejected,
    /// Something is larger than allowed (message, body, folder list).
    TooLarge,
    /// A limit was reached or the operation is already running; try again later.
    Busy,
    /// The mail server did not answer in time, or the operation took too long.
    Timeout,
    /// A message may or may not have been sent. Do not resend automatically.
    OutcomeUnknown,
    /// Something went wrong inside WeMailIt.
    Internal,
    /// The mail server refuses this change for good (read-only folder, missing
    /// permission, or a server that cannot do it safely). Retrying does not help.
    Refused,
}

impl ErrorCode {
    /// The code as a stable `snake_case` string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::InvalidInput => "invalid_input",
            Self::AuthenticationFailed => "authentication_failed",
            Self::ConnectionFailed => "connection_failed",
            Self::ServerRejected => "server_rejected",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
            Self::Timeout => "timeout",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Internal => "internal",
            Self::Refused => "refused",
        }
    }
}

/// A client-safe error: what an [`OwnerHandle`](crate::OwnerHandle) operation
/// returns. The message may be shown to the end user (see the module docs for what
/// it never contains).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct MailError {
    /// Stable category.
    pub code: ErrorCode,
    /// End-user message (English).
    pub message: String,
    /// For [`ErrorCode::InvalidInput`]: the offending field, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
    /// For refused recipients: each address with the server's code and a short
    /// sanitised reason.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<RejectedRecipient>,
    /// For [`ErrorCode::AuthenticationFailed`]: what exactly the mail server
    /// said, when the engine knows. Never serialised: the server's responses
    /// are the same for every authentication failure; the desktop app reads it
    /// to decide whether a saved password is removed.
    #[serde(skip)]
    pub auth: Option<AuthDetail>,
    /// For a refusal of forwarded attachments (field `forward_attachments`):
    /// each refused entry by its place in
    /// [`Draft::forward_attachments`](crate::Draft::forward_attachments).
    /// Answer it with [`crate::forward_refusal`]. Never serialised.
    #[serde(skip)]
    pub forward: Vec<(usize, crate::compose::ForwardProblem)>,
    /// For [`ErrorCode::Busy`] when the engine knows when to try again: the
    /// seconds until then (the large-draft pace). Never serialised; hosts put
    /// it in their own retry hint.
    #[serde(skip)]
    pub retry_after: Option<u64>,
    /// For a refused picture in the text (field [`PICTURES_FIELD`]): whether
    /// it was a kept one, its place, and why. Answer it with
    /// [`crate::picture_refusal`]. Never serialised. The place is a `u16`
    /// (at most 50 pictures, saturating) so the error stays small: it packs
    /// beside `code` and `auth`.
    #[serde(skip)]
    pub picture: Option<(bool, u16, crate::compose::pictures::PictureProblem)>,
}

/// [`MailError::field`] of an error about a picture in the text; the details
/// are in [`MailError::picture`].
pub const PICTURES_FIELD: &str = "pictures";

/// The detail of an [`ErrorCode::AuthenticationFailed`] error ([`MailError::auth`]).
/// `None` there means a refusal that does not say why: an IMAP `NO` without a
/// response code or with `[ALERT]`, or an SMTP `535`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthDetail {
    /// The IMAP server answered `NO [AUTHENTICATIONFAILED]` (RFC 5530): the
    /// user name or password is wrong.
    CredentialsRefused,
    /// No password is stored for the account; no server was asked.
    NoSavedPassword,
}

/// `text` with its first letter upper case.
fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The context of an [`Error::Io`] raised while resolving a server name.
pub(crate) const RESOLVING: &str = "resolving the server name";

/// Hints [`MailError::from_internal`] adds to a connection failure for a host
/// with detailed connect errors (the desktop policy), with the problem each
/// stands for. One list, so [`MailError::connect_problem`] cannot drift from the
/// texts.
const CONNECT_HINTS: &[(&str, ConnectProblem)] = &[
    (
        " The server's certificate could not be verified or TLS failed.",
        ConnectProblem::Certificate,
    ),
    (
        " The server does not offer a secure connection.",
        ConnectProblem::NotEncrypted,
    ),
    (
        " Connections to this address are not allowed.",
        ConnectProblem::NotAllowed,
    ),
    (
        " The server did not answer in time.",
        ConnectProblem::NoAnswer,
    ),
    (
        " The server name was not found.",
        ConnectProblem::NameNotFound,
    ),
    (
        " The server could not be reached.",
        ConnectProblem::Unreachable,
    ),
    (
        " The server did not respond like a mail server.",
        ConnectProblem::NotMailServer,
    ),
];

/// Why a connection to a mail server failed, as far as an engine with detailed
/// connect errors (the desktop policy) tells: see [`MailError::connect_problem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectProblem {
    /// The server name did not resolve.
    NameNotFound,
    /// Nothing accepted the connection (refused, unreachable network).
    Unreachable,
    /// The certificate could not be verified, or TLS failed.
    Certificate,
    /// The server offers no encrypted connection (no STARTTLS).
    NotEncrypted,
    /// The connect policy refused the address.
    NotAllowed,
    /// The server did not answer in time while connecting.
    NoAnswer,
    /// Something answered, but not like a mail server.
    NotMailServer,
}

impl ConnectProblem {
    /// A stable `snake_case` name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameNotFound => "name_not_found",
            Self::Unreachable => "unreachable",
            Self::Certificate => "certificate",
            Self::NotEncrypted => "not_encrypted",
            Self::NotAllowed => "not_allowed",
            Self::NoAnswer => "no_answer",
            Self::NotMailServer => "not_mail_server",
        }
    }
}

impl MailError {
    /// Why connecting failed, for a [`ErrorCode::ConnectionFailed`] error of an
    /// engine with detailed connect errors (the desktop policy; with the server
    /// policy every connection failure reads the same and this is `None`).
    pub fn connect_problem(&self) -> Option<ConnectProblem> {
        if self.code != ErrorCode::ConnectionFailed {
            return None;
        }
        CONNECT_HINTS
            .iter()
            .find(|(hint, _)| self.message.ends_with(hint))
            .map(|(_, problem)| *problem)
    }

    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
            retry_after: None,
            picture: None,
        }
    }

    /// The client-safe form of an error of the filter service (ManageSieve):
    /// its own wording, never the server's text.
    fn from_sieve(err: &Error, detailed_connect: bool) -> Self {
        Self::from_service(
            err,
            detailed_connect,
            "the mail server's filter service (ManageSieve)",
        )
    }

    /// The client-safe form of an error of the calendar and contacts service
    /// (DAV): its own wording (never "IMAP"), never the server's text.
    fn from_dav(err: &Error, detailed_connect: bool) -> Self {
        Self::from_service(
            err,
            detailed_connect,
            "the mail server's calendar and contacts service (DAV)",
        )
    }

    /// The client-safe form of an error of a service of the mail host other
    /// than IMAP and SMTP, named `service` (lower case, with its article).
    fn from_service(err: &Error, detailed_connect: bool, service: &str) -> Self {
        use ErrorCode as C;
        match err {
            Error::AuthenticationFailed(_) | Error::CredentialsRefused(_) => Self::new(
                C::AuthenticationFailed,
                format!("{} did not accept the sign-in.", capital(service)),
            ),
            Error::AuthUnavailable(_) => Self::new(
                C::ServerRejected,
                format!(
                    "{} cannot check the sign-in right now. Try again later.",
                    capital(service)
                ),
            ),
            Error::Connect { .. } => {
                let imap = Self::from_internal(err, detailed_connect);
                let hint = imap
                    .message
                    .strip_prefix("Could not connect to the mail server.")
                    .unwrap_or_default();
                Self::new(
                    C::ConnectionFailed,
                    format!("Could not connect to {service}.{hint}"),
                )
            }
            Error::Io { .. }
            | Error::Tls(_)
            | Error::TlsSetup { .. }
            | Error::PolicyDenied(_)
            | Error::Insecure(_) => Self::new(
                C::ConnectionFailed,
                format!("The connection to {service} failed."),
            ),
            Error::Timeout(_) => Self::new(
                C::Timeout,
                format!("{} did not answer in time.", capital(service)),
            ),
            Error::Protocol(_) => Self::new(
                C::ServerRejected,
                format!(
                    "{} sent a response WeMailIt could not use.",
                    capital(service)
                ),
            ),
            Error::CommandFailed { command, .. } => Self::new(
                C::ServerRejected,
                format!("{} refused the request ({command}).", capital(service)),
            ),
            Error::Unsupported(_) => Self::new(
                C::ServerRejected,
                format!("{} cannot do this.", capital(service)),
            ),
            // Rules too large for a script: the client's to fix.
            Error::InvalidConfig { field, .. } if *field == crate::sieve::SCRIPT_FIELD => {
                Self::from_internal(err, detailed_connect)
            }
            // Something the server listed that WeMailIt cannot use (a script
            // name with a control character, too many scripts): never "load
            // the filters again" or "too many rules", which the client cannot
            // fix.
            Error::InvalidConfig { .. } | Error::TooMany(_) => Self::new(
                C::ServerRejected,
                format!("{} holds something WeMailIt cannot use.", capital(service)),
            ),
            Error::ManageSieve(inner) => Self::from_sieve(inner, detailed_connect),
            Error::Dav(inner) => Self::from_dav(inner, detailed_connect),
            other => Self::from_internal(other, detailed_connect),
        }
    }

    /// Builds the client-safe form of `err`. `detailed_connect` (the desktop
    /// policy) adds a hint why a connection failed; with the server policy every
    /// connection failure reads the same.
    #[allow(clippy::too_many_lines)] // one arm per error variant, kept together
    pub(crate) fn from_internal(err: &Error, detailed_connect: bool) -> Self {
        use ErrorCode as C;
        match err {
            Error::InvalidConfig { field, .. } if *field == crate::sieve::SCRIPT_FIELD => Self {
                field: Some(field),
                ..Self::new(
                    C::TooLarge,
                    "These filter rules make a larger filter script than WeMailIt writes. \
                     Use fewer rules, or shorter text in them.",
                )
            },
            Error::InvalidConfig { field, reason } => Self {
                field: Some(field),
                ..Self::new(C::InvalidInput, format!("Invalid {field}: {reason}."))
            },
            Error::InvalidDraft { field, reason } => {
                let code = if matches!(*field, "draft" | "attachments.data") {
                    C::TooLarge
                } else {
                    C::InvalidInput
                };
                Self {
                    field: Some(field),
                    ..Self::new(code, format!("The message cannot be sent: {reason}."))
                }
            }
            Error::ForwardRefused(problems) => {
                let all_too_large = problems
                    .iter()
                    .all(|(_, p)| *p == crate::compose::ForwardProblem::TooLarge);
                Self {
                    field: Some("forward_attachments"),
                    forward: problems.clone(),
                    ..Self::new(
                        if all_too_large {
                            C::TooLarge
                        } else {
                            C::InvalidInput
                        },
                        "The message cannot be sent: attachments of the original cannot be \
                         forwarded.",
                    )
                }
            }
            Error::NotFound { what, .. } => {
                Self::new(C::NotFound, format!("The {what} was not found."))
            }
            Error::MissingSecret(_) => Self {
                auth: Some(AuthDetail::NoSavedPassword),
                ..Self::new(
                    C::AuthenticationFailed,
                    "No password is stored for this account. Enter it again.",
                )
            },
            Error::CredentialsRefused(reason) => Self {
                auth: Some(AuthDetail::CredentialsRefused),
                ..Self::from_internal(
                    &Error::AuthenticationFailed(reason.clone()),
                    detailed_connect,
                )
            },
            Error::AuthenticationFailed(reason) => {
                let reason = short_reason(reason);
                Self::new(
                    C::AuthenticationFailed,
                    if reason.is_empty() {
                        "The mail server did not accept the user name or password.".to_owned()
                    } else {
                        format!(
                            "The mail server did not accept the user name or password ({reason})."
                        )
                    },
                )
            }
            Error::AuthUnavailable(_) => Self::new(
                C::ServerRejected,
                "The mail server cannot check the password right now. Try again later.",
            ),
            Error::Connect { source, .. } => {
                let hint = if detailed_connect {
                    let problem = match source.as_ref() {
                        Error::Tls(_)
                        | Error::TlsSetup {
                            problem: TlsProblem::Certificate,
                            ..
                        } => ConnectProblem::Certificate,
                        Error::TlsSetup {
                            problem: TlsProblem::NotTls,
                            ..
                        }
                        | Error::Insecure(_) => ConnectProblem::NotEncrypted,
                        Error::PolicyDenied(_) => ConnectProblem::NotAllowed,
                        Error::Timeout(_) => ConnectProblem::NoAnswer,
                        Error::Io { context, .. } if *context == RESOLVING => {
                            ConnectProblem::NameNotFound
                        }
                        Error::TlsSetup { .. } | Error::Io { .. } => ConnectProblem::Unreachable,
                        _ => ConnectProblem::NotMailServer,
                    };
                    CONNECT_HINTS
                        .iter()
                        .find(|(_, p)| *p == problem)
                        .map_or("", |(hint, _)| hint)
                } else {
                    ""
                };
                Self::new(
                    C::ConnectionFailed,
                    format!("Could not connect to the mail server.{hint}"),
                )
            }
            Error::Io { .. } | Error::Tls(_) | Error::TlsSetup { .. } | Error::PolicyDenied(_) => {
                Self::new(
                    C::ConnectionFailed,
                    "The connection to the mail server failed.",
                )
            }
            Error::Insecure(_) => Self::new(
                C::InvalidInput,
                "The mail server must be reached over TLS or STARTTLS.",
            ),
            Error::Timeout(_) => Self::new(
                C::Timeout,
                "The mail server did not answer in time, or the operation took too long.",
            ),
            Error::Protocol(_) | Error::SmtpProtocol(_) => Self::new(
                C::ServerRejected,
                "The mail server sent a response WeMailIt could not use.",
            ),
            Error::CommandFailed { command, .. } => Self::new(
                C::ServerRejected,
                format!("The mail server refused the request ({command})."),
            ),
            Error::SmtpRejected { stage, code, .. } => Self::new(
                C::ServerRejected,
                format!("The mail server rejected {stage} ({code})."),
            ),
            Error::RecipientsRejected(list) => Self {
                rejected: list
                    .iter()
                    .map(|r| RejectedRecipient {
                        address: r.address.clone(),
                        code: r.code,
                        reason: short_reason(&r.reason),
                    })
                    .collect(),
                ..Self::new(
                    C::ServerRejected,
                    "The mail server refused all recipients. Nothing was sent.",
                )
            },
            Error::MessageTooLarge { limit, .. } => Self::new(
                C::TooLarge,
                format!("The message is larger than the mail server accepts ({limit} bytes)."),
            ),
            Error::Unsupported(what) => Self::new(C::ServerRejected, format!("{what}.")),
            Error::BodyTooLarge { limit, .. } => Self::new(
                C::TooLarge,
                format!("The message is larger than WeMailIt downloads ({limit} bytes)."),
            ),
            Error::AttachmentTooLarge { limit, .. } => Self::new(
                C::TooLarge,
                format!("The attachment is larger than WeMailIt downloads ({limit} bytes)."),
            ),
            Error::TooMany(what) => Self::new(C::TooLarge, format!("{what}.")),
            Error::Busy(what) => Self::new(C::Busy, format!("{what}.")),
            Error::SendOutcomeUnknown(_) => Self::new(
                C::OutcomeUnknown,
                "The message may or may not have been sent. Check the Sent folder before \
                 sending it again.",
            ),
            Error::InvalidAction { field, reason } => Self {
                field: Some(field),
                ..Self::new(C::InvalidInput, reason.clone())
            },
            Error::Refused(reason) => Self::new(C::Refused, reason.clone()),
            Error::DraftNotSaved { field, reason } => {
                let code = if matches!(*field, "draft" | "attachments.data") {
                    C::TooLarge
                } else {
                    C::InvalidInput
                };
                Self {
                    field: Some(field),
                    ..Self::new(code, format!("The draft cannot be saved: {reason}."))
                }
            }
            Error::PictureRefused {
                kept,
                place,
                problem,
            } => {
                let (too_large, field) =
                    crate::compose::pictures::picture_refusal(*kept, *place, *problem, "pictures");
                Self {
                    field: Some(PICTURES_FIELD),
                    picture: Some((*kept, u16::try_from(*place).unwrap_or(u16::MAX), *problem)),
                    ..Self::new(
                        if too_large {
                            C::TooLarge
                        } else {
                            C::InvalidInput
                        },
                        field.message,
                    )
                }
            }
            Error::KeptFilesRefused {
                problems,
                copy_missing: true,
            } => Self {
                field: Some(SAVED_COPY_FIELD),
                forward: problems.clone(),
                ..Self::new(
                    C::NotFound,
                    "The saved draft was not found, so its files cannot be kept.",
                )
            },
            Error::KeptFilesRefused { problems, .. } => {
                let all_too_large = problems
                    .iter()
                    .all(|(_, p)| *p == crate::compose::ForwardProblem::TooLarge);
                Self {
                    field: Some(KEPT_FILES_FIELD),
                    forward: problems.clone(),
                    ..Self::new(
                        if all_too_large {
                            C::TooLarge
                        } else {
                            C::InvalidInput
                        },
                        "Files of the saved draft are not there any more.",
                    )
                }
            }
            Error::DraftPaced {
                retry_after,
                manual: false,
            } => Self {
                field: Some(DRAFT_PACE_FIELD),
                retry_after: Some(retry_after.as_secs().max(1)),
                ..Self::new(
                    C::Busy,
                    "A draft this large is saved at most every two minutes. It is saved again \
                     shortly.",
                )
            },
            Error::DraftPaced {
                retry_after,
                manual: true,
            } => Self {
                field: Some(DRAFT_MANUAL_PACE_FIELD),
                // Rounded up: a wait of 9.4 s is 10, never less than the rest.
                retry_after: Some(
                    (retry_after.as_secs() + u64::from(retry_after.subsec_nanos() > 0)).max(1),
                ),
                ..Self::new(
                    C::Busy,
                    "A draft this large can be saved by hand at most every 10 seconds. Try \
                     again in a moment.",
                )
            },
            Error::ScheduledSending => Self {
                field: Some(SCHEDULED_SENDING_FIELD),
                ..Self::new(
                    C::Refused,
                    "This message is being sent from Scheduled right now. Nothing else was done.",
                )
            },
            Error::DraftsFolderMissing => Self {
                field: Some(DRAFTS_FOLDER_FIELD),
                ..Self::new(
                    C::Refused,
                    "This account has no Drafts folder. Create one, or choose a folder for drafts.",
                )
            },
            Error::MailboxFull => Self {
                field: Some(MAILBOX_FULL_FIELD),
                ..Self::new(
                    C::ServerRejected,
                    "The mailbox is full, so the draft was not saved on the mail server.",
                )
            },
            Error::ManageSieve(inner) => Self::from_sieve(inner, detailed_connect),
            Error::Dav(inner) => Self::from_dav(inner, detailed_connect),
            Error::Store(_) | Error::SecretStore(_) | Error::Mime(_) | Error::Internal(_) => {
                Self::new(C::Internal, "Something went wrong in WeMailIt.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_config_message_names_the_field() {
        let err = Error::invalid_config("imap.port", "must not be 0");
        assert_eq!(
            err.to_string(),
            "invalid configuration: imap.port: must not be 0"
        );
    }

    /// The desktop reads why a connection failed from the client error; the
    /// server policy tells nothing.
    #[test]
    fn connect_problems_are_read_back_from_detailed_errors_only() {
        let io = |context: &'static str| Error::Io {
            context,
            message: "os error".into(),
        };
        for (cause, problem) in [
            (io(RESOLVING), ConnectProblem::NameNotFound),
            (io("connecting to the server"), ConnectProblem::Unreachable),
            (Error::Tls("bad".into()), ConnectProblem::Certificate),
            (Error::Insecure("no".into()), ConnectProblem::NotEncrypted),
            (Error::PolicyDenied("no".into()), ConnectProblem::NotAllowed),
            (Error::Timeout("connecting"), ConnectProblem::NoAnswer),
            (Error::protocol("odd"), ConnectProblem::NotMailServer),
        ] {
            let err = Error::connect("IMAP")(cause);
            let desktop = MailError::from_internal(&err, true);
            assert_eq!(desktop.connect_problem(), Some(problem), "{desktop:?}");
            assert_eq!(
                MailError::from_internal(&err, false).connect_problem(),
                None
            );
        }
        let auth = MailError::from_internal(&Error::AuthenticationFailed(String::new()), true);
        assert_eq!(auth.connect_problem(), None);
    }

    /// `NO [AUTHENTICATIONFAILED]` reads exactly like any other refusal (code,
    /// message, serialised form: the server's answers do not change); only the
    /// unserialised `auth` detail tells it apart, as it does a missing password.
    #[test]
    fn the_authentication_detail_is_carried_but_never_serialised() {
        let plain = MailError::from_internal(&Error::AuthenticationFailed("nope".into()), false);
        let refused = MailError::from_internal(&Error::CredentialsRefused("nope".into()), false);
        assert_eq!(plain.auth, None);
        assert_eq!(refused.auth, Some(AuthDetail::CredentialsRefused));
        assert_eq!(refused.code, plain.code);
        assert_eq!(refused.message, plain.message);
        assert_eq!(
            serde_json::to_value(&refused).unwrap(),
            serde_json::to_value(&plain).unwrap()
        );
        let missing = MailError::from_internal(&Error::MissingSecret(1), false);
        assert_eq!(missing.code, ErrorCode::AuthenticationFailed);
        assert_eq!(missing.auth, Some(AuthDetail::NoSavedPassword));
        assert!(!serde_json::to_string(&missing).unwrap().contains("auth\""));
        for other in [Error::Timeout("x"), Error::AuthUnavailable("x".into())] {
            assert_eq!(MailError::from_internal(&other, false).auth, None);
        }
    }

    /// Why logs of engine failures carry the client error's code and not the
    /// internal error's `Display`: several variants show the mail server's own
    /// words (here a mailbox name the server echoed).
    #[test]
    fn display_of_internal_errors_can_carry_server_text() {
        for err in [
            Error::AuthenticationFailed("mailbox Secret-Project is locked".into()),
            Error::protocol("unexpected * LIST () \"/\" Secret-Project"),
            Error::SmtpRejected {
                stage: "DATA",
                code: 554,
                reason: "Secret-Project".into(),
            },
        ] {
            assert!(err.to_string().contains("Secret-Project"), "{err}");
            let client = MailError::from_internal(&err, true);
            assert!(!client.code.as_str().contains("Secret-Project"));
        }
    }

    #[test]
    fn server_text_is_sanitised_and_truncated() {
        assert_eq!(server_text("a\r\nb\u{7}"), "a  b");
        let long = "x".repeat(500);
        assert_eq!(server_text(&long).chars().count(), 201);
        assert_eq!(short_reason(&long).chars().count(), MAX_REASON_CHARS + 1);
    }

    /// Every connection failure reads the same under the server policy, and no
    /// internal detail (addresses, IO or TLS text, server text) reaches clients.
    #[test]
    fn client_errors_hide_internal_detail() {
        let causes = [
            Error::Io {
                context: "connecting",
                message: "Connection refused (os error 111) 10.1.2.3:993".into(),
            },
            Error::Timeout("connecting to the server"),
            Error::Tls("invalid peer certificate: UnknownIssuer 10.1.2.3".into()),
            Error::PolicyDenied("mail.example resolves to 10.1.2.3, a private address".into()),
            Error::Insecure("the SMTP server refused STARTTLS: 454 secret-banner".into()),
            Error::CommandFailed {
                command: "greeting",
                code: None,
                reason: "secret-banner".into(),
            },
            Error::protocol("unexpected server greeting"),
        ];
        let first = MailError::from_internal(
            &Error::connect("SMTP")(Error::Internal(String::new())),
            false,
        );
        for cause in causes {
            let err = Error::connect("IMAP")(cause);
            let client = MailError::from_internal(&err, false);
            assert_eq!(client, first, "{err}");
            assert_eq!(client.code, ErrorCode::ConnectionFailed);
            for leak in ["10.1.2.3", "refused", "secret-banner", "Issuer", "private"] {
                assert!(!client.message.contains(leak), "{client:?}");
            }
            // The desktop policy may hint at the cause, still without detail.
            let desktop = MailError::from_internal(&err, true);
            assert!(!desktop.message.contains("10.1.2.3"), "{desktop:?}");
            assert!(!desktop.message.contains("secret-banner"), "{desktop:?}");
        }
        for internal in [
            Error::Store("no such table: accounts at /srv/data/mail.db".into()),
            Error::SecretStore("keyring D-Bus error".into()),
            Error::Internal("panic at src/engine.rs".into()),
            Error::Mime("bad part".into()),
        ] {
            let client = MailError::from_internal(&internal, true);
            assert_eq!(client.code, ErrorCode::Internal);
            assert_eq!(client.message, "Something went wrong in WeMailIt.");
        }
        let smtp = MailError::from_internal(
            &Error::SmtpRejected {
                stage: "the message",
                code: 554,
                reason: "internal relay host 10.9.9.9 said no".into(),
            },
            true,
        );
        assert!(!smtp.message.contains("10.9.9.9"), "{smtp:?}");
        let auth = MailError::from_internal(
            &Error::AuthenticationFailed(format!("bad\r\nlogin {}", "x".repeat(300))),
            false,
        );
        assert!(auth.message.len() < 220, "{auth:?}");
        assert!(!auth.message.contains('\n'));
    }

    /// A refused command shows (and logs) its name and response code, never the
    /// server's text, which may name a mailbox.
    #[test]
    fn refused_commands_display_no_server_text() {
        let err = Error::CommandFailed {
            command: "UID MOVE",
            code: Some("SERVERBUG".into()),
            reason: "cannot write to mailbox \"Private/Lawyer\"".into(),
        };
        assert_eq!(err.to_string(), "IMAP UID MOVE failed [SERVERBUG]");
        let err = Error::CommandFailed {
            command: "SELECT",
            code: None,
            reason: "Mailbox Private/Lawyer does not exist".into(),
        };
        assert_eq!(err.to_string(), "IMAP SELECT failed");
        assert!(!format!("{err}").contains("Lawyer"));
    }

    /// Filter service errors read as ManageSieve, never as IMAP, and carry
    /// none of the server's text, in logs or for clients.
    #[test]
    fn managesieve_errors_have_their_own_wording_and_no_server_text() {
        let secret = "Private/Lawyer forward@evil.example";
        for (inner, code) in [
            (
                Error::AuthenticationFailed(secret.into()),
                ErrorCode::AuthenticationFailed,
            ),
            (
                Error::AuthUnavailable(secret.into()),
                ErrorCode::ServerRejected,
            ),
            (
                Error::CommandFailed {
                    command: "PUTSCRIPT",
                    code: Some("TRYLATER".into()),
                    reason: secret.into(),
                },
                ErrorCode::ServerRejected,
            ),
            (Error::protocol(secret), ErrorCode::ServerRejected),
            (Error::Timeout("reading"), ErrorCode::Timeout),
            (
                Error::connect("ManageSieve")(Error::Io {
                    context: "connecting to the server",
                    message: "refused".into(),
                }),
                ErrorCode::ConnectionFailed,
            ),
        ] {
            let err = Error::sieve(inner);
            let shown = err.to_string();
            assert!(shown.starts_with("ManageSieve"), "{shown}");
            assert!(!shown.contains("IMAP"), "{shown}");
            assert!(!shown.contains("Lawyer"), "{shown}");
            for detailed in [false, true] {
                let client = MailError::from_internal(&err, detailed);
                assert_eq!(client.code, code, "{client:?}");
                assert!(client.message.contains("ManageSieve"), "{client:?}");
                assert!(!client.message.contains("IMAP"), "{client:?}");
                assert!(!client.message.contains("Lawyer"), "{client:?}");
                assert!(!client.message.contains("evil"), "{client:?}");
            }
        }
        // Wrapping twice changes nothing.
        let once = Error::sieve(Error::Timeout("x"));
        assert_eq!(Error::sieve(Error::sieve(Error::Timeout("x"))), once);
    }

    #[test]
    fn codes_serialise_in_snake_case() {
        let err = MailError::from_internal(
            &Error::NotFound {
                what: "account",
                id: 7,
            },
            false,
        );
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], "not_found");
        assert_eq!(json["code"], ErrorCode::NotFound.as_str());
        assert!(!json.to_string().contains('7'), "{json}");
    }
}
