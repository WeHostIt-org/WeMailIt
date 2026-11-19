//! Error type shared by the engine.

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
}

impl Error {
    /// Builds an [`Error::InvalidConfig`].
    pub fn invalid_config(field: &'static str, reason: impl Into<String>) -> Self {
        Self::InvalidConfig {
            field,
            reason: reason.into(),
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
}
