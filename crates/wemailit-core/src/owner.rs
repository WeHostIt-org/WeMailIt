//! Owners (tenants): who an account belongs to.
//!
//! Every account belongs to exactly one [`OwnerId`], supplied by the host
//! application: the HTTP server passes its signed-in user, the desktop app uses
//! [`OwnerId::local`]. The only public way to reach accounts and mail is an
//! [`OwnerHandle`](crate::OwnerHandle) obtained with
//! [`Engine::for_owner`](crate::Engine::for_owner); every store lookup made through
//! it is constrained to that owner in the SQL itself.

use std::fmt;

use crate::error::{Error, Result};

/// Longest owner id, in bytes.
pub const MAX_OWNER_ID_LEN: usize = 128;

/// The reserved id of the single local owner of the desktop app.
const LOCAL: &str = "local";

/// An opaque owner (tenant) id chosen by the host application.
///
/// It consists of 1 to [`MAX_OWNER_ID_LEN`] ASCII letters, digits and `.`, `_`,
/// `:` or `-`, so it can be embedded in secret store keys without escaping. The
/// value `local` is reserved for [`OwnerId::local`]; the server should use a
/// prefixed form such as `user:42`.
///
/// The engine treats the id as an opaque label: it never derives permissions from
/// it. The host is responsible for passing the id of the authenticated user.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OwnerId(String);

impl OwnerId {
    /// Builds an owner id from a host-supplied value.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the value is empty, too long, contains other
    /// characters than the ones listed on [`OwnerId`], or is the reserved `local`.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value == LOCAL {
            return Err(Error::invalid_config(
                "owner",
                "`local` is reserved for OwnerId::local()",
            ));
        }
        Self::checked(value)
    }

    /// The single owner of the desktop app (and the owner of accounts created
    /// before owners existed).
    pub fn local() -> Self {
        Self(LOCAL.to_owned())
    }

    /// The id as a string, for logs and storage.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Restores an id read back from the store (tests).
    #[cfg(test)]
    pub(crate) fn from_stored(value: String) -> Result<Self> {
        Self::checked(value)
    }

    fn checked(value: String) -> Result<Self> {
        if value.is_empty() || value.len() > MAX_OWNER_ID_LEN {
            return Err(Error::invalid_config(
                "owner",
                format!("must be 1 to {MAX_OWNER_ID_LEN} characters"),
            ));
        }
        if !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        {
            return Err(Error::invalid_config(
                "owner",
                "may only contain ASCII letters, digits, '.', '_', ':' and '-'",
            ));
        }
        Ok(Self(value))
    }
}

impl fmt::Debug for OwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OwnerId({})", self.0)
    }
}

impl fmt::Display for OwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_ids_are_validated() {
        assert_eq!(OwnerId::new("user:42").unwrap().as_str(), "user:42");
        assert_eq!(OwnerId::local().as_str(), "local");
        for bad in ["", "local", "a/b", "a b", "ü", "a\nb", &"x".repeat(129)] {
            assert!(OwnerId::new(bad).is_err(), "accepted {bad:?}");
        }
        assert!(OwnerId::new("x".repeat(128)).is_ok());
        assert!(OwnerId::from_stored("local".into()).is_ok());
    }
}
