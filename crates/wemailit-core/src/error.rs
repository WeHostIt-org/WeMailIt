//! Error type shared by the engine.
//!
//! Error messages must never contain secrets. Text that comes from a server is
//! passed through [`server_text`], which strips control characters and truncates it.

/// Convenience alias for results returned by the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors produced by the WeMailIt engine.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A configuration value failed validation.
    #[error("invalid configuration: {field}: {reason}")]
    InvalidConfig {
        /// Name of the offending field, e.g. `imap.port`.
        field: &'static str,
        /// Human-readable explanation.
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

    /// The engine refused a connection because it would not be secure, e.g. a server
    /// that does not offer STARTTLS, or an unencrypted transport.
    #[error("insecure connection refused: {0}")]
    Insecure(String),

    /// The server did not answer in time.
    #[error("timed out while {0}")]
    Timeout(&'static str),

    /// The server sent something the engine could not understand.
    #[error("IMAP protocol error: {0}")]
    Protocol(String),

    /// The server rejected the credentials.
    #[error("authentication failed: {0}")]
    AuthenticationFailed(String),

    /// The server answered a command with `NO` or `BAD`.
    #[error("IMAP {command} failed: {reason}")]
    CommandFailed {
        /// The command name, e.g. `SELECT`.
        command: &'static str,
        /// The server's explanation.
        reason: String,
    },

    /// The local store failed.
    #[error("local store error: {0}")]
    Store(String),

    /// The requested object does not exist in the local store.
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
        /// Human-readable explanation.
        reason: String,
    },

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
    RecipientsRejected(Vec<crate::model::RejectedRecipient>),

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

    /// The message was handed to the SMTP server completely, but the connection
    /// failed before the server confirmed it. It may or may not have been sent:
    /// **do not resend automatically.**
    #[error("message may or may not have been sent: {0}")]
    SendOutcomeUnknown(String),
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
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        // rusqlite errors describe the failing operation, not bound parameter values.
        Self::Store(err.to_string())
    }
}

/// Makes server-provided text safe to show: no control characters, at most 200
/// characters.
pub(crate) fn server_text(text: &str) -> String {
    const MAX: usize = 200;
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX)
        .collect();
    if text.chars().count() > MAX {
        out.push('…');
    }
    out.trim().to_owned()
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

    #[test]
    fn server_text_is_sanitised_and_truncated() {
        assert_eq!(server_text("a\r\nb\u{7}"), "a  b");
        let long = "x".repeat(500);
        assert_eq!(server_text(&long).chars().count(), 201);
    }
}
