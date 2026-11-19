//! Secret handling: a redacting, zeroizing [`Secret`] wrapper and the [`SecretStore`]
//! abstraction.
//!
//! Rules this module exists to enforce:
//!
//! - Account passwords never go into the SQLite store, logs, error messages, `Debug`
//!   output or test snapshots.
//! - A [`Secret`] prints as `[redacted]` through both `Debug` and `Display`, is not
//!   `Serialize`, and its memory is overwritten with zeros when it is dropped.
//! - The plaintext is only reachable through [`Secret::expose`], which makes every
//!   use easy to find in review.
//!
//! Only an in-memory store ([`MemorySecretStore`]) exists today. Persistent stores
//! (OS keyring on desktop, encrypted storage on the server) are separate, reviewed
//! work.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::model::AccountId;

/// A secret string such as a password.
///
/// `Debug` and `Display` print `[redacted]`. The buffer is zeroized on drop (also for
/// clones). Use [`Secret::expose`] to read the value.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wraps a secret value. The passed `String` is moved, not copied.
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// Returns the plaintext. Keep the borrow short and never log it.
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    /// Whether the secret is the empty string.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value.to_owned())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Identifies one secret in a [`SecretStore`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey(String);

impl SecretKey {
    /// The key of an account's IMAP password.
    pub fn imap_password(account: AccountId) -> Self {
        Self(format!("account/{}/imap-password", account.0))
    }

    /// The key of an account's separate SMTP password. Usually absent: Mailcow uses
    /// one password for IMAP and SMTP, and the IMAP password is used then.
    pub fn smtp_password(account: AccountId) -> Self {
        Self(format!("account/{}/smtp-password", account.0))
    }

    /// The key as a string, for store implementations.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The prefix shared by every key of `account` (`account/<id>/`), for
    /// [`SecretStore::delete_account`] implementations.
    pub fn account_prefix(account: AccountId) -> String {
        format!("account/{}/", account.0)
    }

    /// Whether this key belongs to `account`.
    pub fn belongs_to(&self, account: AccountId) -> bool {
        self.0.starts_with(&Self::account_prefix(account))
    }
}

/// Storage for secrets, kept apart from the mail store.
///
/// Implementations must not write secrets to logs and must not include them in error
/// messages.
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// Returns the secret stored under `key`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SecretStore`] if the backing store cannot be read.
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>>;

    /// Stores `secret` under `key`, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SecretStore`] if the backing store cannot be written.
    fn set(&self, key: &SecretKey, secret: Secret) -> Result<()>;

    /// Removes the secret stored under `key`. Removing a missing key is not an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SecretStore`] if the backing store cannot be written.
    fn delete(&self, key: &SecretKey) -> Result<()>;

    /// Removes **every** secret of `account` (every key for which
    /// [`SecretKey::belongs_to`] holds: the IMAP and SMTP passwords and any key
    /// added later), as one operation: afterwards none of them may be readable,
    /// and on error none should have been removed. Removing an account without
    /// secrets is not an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SecretStore`] if the backing store cannot be written.
    fn delete_account(&self, account: AccountId) -> Result<()>;
}

/// A [`SecretStore`] that keeps secrets in process memory only.
///
/// Secrets are lost when the process exits. Values are zeroized when replaced,
/// deleted or when the store is dropped.
#[derive(Default)]
pub struct MemorySecretStore {
    secrets: Mutex<HashMap<SecretKey, Secret>>,
}

impl MemorySecretStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<SecretKey, Secret>>> {
        self.secrets
            .lock()
            .map_err(|_| Error::SecretStore("in-memory secret store lock poisoned".into()))
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.secrets.lock().map_or(0, |m| m.len());
        f.debug_struct("MemorySecretStore")
            .field("secrets", &count)
            .finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>> {
        Ok(self.lock()?.get(key).cloned())
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> Result<()> {
        self.lock()?.insert(key.clone(), secret);
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        self.lock()?.remove(key);
        Ok(())
    }

    fn delete_account(&self, account: AccountId) -> Result<()> {
        // One lock: no reader sees a half-removed account.
        self.lock()?.retain(|key, _| !key.belongs_to(account));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_are_redacted() {
        let secret = Secret::from("hunter2-very-secret");
        assert_eq!(format!("{secret}"), "[redacted]");
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
        assert!(!format!("{secret:#?}").contains("hunter2"));
        assert_eq!(secret.expose(), "hunter2-very-secret");
    }

    #[test]
    fn memory_store_round_trip_and_debug_hides_values() {
        let store = MemorySecretStore::new();
        let key = SecretKey::imap_password(AccountId(7));
        assert_eq!(key.as_str(), "account/7/imap-password");
        assert!(store.get(&key).unwrap().is_none());
        store.set(&key, Secret::from("pa55word")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "pa55word");
        let dbg = format!("{store:?}");
        assert!(!dbg.contains("pa55word"), "{dbg}");
        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
        store.delete(&key).unwrap();
    }

    #[test]
    fn delete_account_removes_every_key_of_that_account_only() {
        let store = MemorySecretStore::new();
        for id in [1, 10, 11] {
            store
                .set(&SecretKey::imap_password(AccountId(id)), Secret::from("i"))
                .unwrap();
            store
                .set(&SecretKey::smtp_password(AccountId(id)), Secret::from("s"))
                .unwrap();
        }
        store.delete_account(AccountId(1)).unwrap();
        assert!(store
            .get(&SecretKey::imap_password(AccountId(1)))
            .unwrap()
            .is_none());
        assert!(store
            .get(&SecretKey::smtp_password(AccountId(1)))
            .unwrap()
            .is_none());
        // `account/1/` is not a prefix of `account/10/`.
        for id in [10, 11] {
            assert!(store
                .get(&SecretKey::smtp_password(AccountId(id)))
                .unwrap()
                .is_some());
        }
        store.delete_account(AccountId(1)).unwrap();
    }
}
