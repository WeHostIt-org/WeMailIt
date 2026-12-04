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
//! - Every [`SecretKey`] names its owner **and** its account. The engine only
//!   builds keys from an account it has just found under the calling
//!   [`OwnerHandle`](crate::OwnerHandle)'s owner, so a secret is never read through
//!   another owner's handle; a store may additionally partition by owner.
//!
//! ## The store contract
//!
//! [`SecretStore`] methods are **synchronous and may block** (disk, an OS keyring
//! over IPC, a key-derivation function). The engine never calls them on an async
//! worker: every call runs on Tokio's blocking pool. Implementations must therefore
//! not use the Tokio runtime themselves (no `Handle::block_on`).
//!
//! Only an in-memory store ([`MemorySecretStore`]) exists here. Persistent stores
//! (an encrypted store for the server, the OS keyring on desktop) are separate,
//! reviewed work; `docs/development.md` lists what each needs.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::model::AccountId;
use crate::owner::OwnerId;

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

/// Which secret of an account a [`SecretKey`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SecretKind {
    /// The IMAP password.
    ImapPassword,
    /// A separate SMTP password. Usually absent: Mailcow uses one password for IMAP
    /// and SMTP, and the IMAP password is used then.
    SmtpPassword,
    /// The key the addresses of the account's subscribed calendars are
    /// sealed with in the mail store (an address may hold a private key of
    /// its own): kept beside the passwords, with the same protection, and
    /// removed with the account.
    CalendarFeedKey,
}

impl SecretKind {
    /// Stable name, for storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ImapPassword => "imap-password",
            Self::SmtpPassword => "smtp-password",
            Self::CalendarFeedKey => "calendar-feed-key",
        }
    }
}

/// Identifies one secret in a [`SecretStore`]: owner, account and kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey {
    owner: OwnerId,
    account: AccountId,
    kind: SecretKind,
}

impl SecretKey {
    /// The key of `kind` for `account` of `owner`.
    pub fn new(owner: OwnerId, account: AccountId, kind: SecretKind) -> Self {
        Self {
            owner,
            account,
            kind,
        }
    }

    /// The owner of the account.
    pub fn owner(&self) -> &OwnerId {
        &self.owner
    }

    /// The account.
    pub fn account(&self) -> AccountId {
        self.account
    }

    /// Which secret.
    pub fn kind(&self) -> SecretKind {
        self.kind
    }

    /// A stable, unambiguous name for storage:
    /// `owner/<owner>/account/<id>/<kind>`. Owner ids cannot contain `/`.
    pub fn storage_name(&self) -> String {
        format!(
            "{}{}",
            Self::account_prefix(&self.owner, self.account),
            self.kind.as_str()
        )
    }

    /// The prefix of [`SecretKey::storage_name`] shared by every key of `account`
    /// (`owner/<owner>/account/<id>/`).
    pub fn account_prefix(owner: &OwnerId, account: AccountId) -> String {
        format!("owner/{owner}/account/{}/", account.0)
    }

    /// Whether this key belongs to `account` of `owner`.
    pub fn belongs_to(&self, owner: &OwnerId, account: AccountId) -> bool {
        &self.owner == owner && self.account == account
    }
}

/// Storage for secrets, kept apart from the mail store. See the module docs for the
/// contract (synchronous, may block, called on the blocking pool).
///
/// Implementations must not write secrets to logs and must not include them in
/// error messages, and must keep secrets of different keys apart (a key is the
/// whole triple of owner, account and kind).
pub trait SecretStore: Send + Sync + fmt::Debug + 'static {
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

    /// Removes **every** secret of `account` of `owner` (every key for which
    /// [`SecretKey::belongs_to`] holds: the IMAP and SMTP passwords and any kind
    /// added later), as one operation: afterwards none of them may be readable,
    /// and on error none should have been removed. Removing an account without
    /// secrets is not an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::SecretStore`] if the backing store cannot be written.
    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> Result<()>;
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

    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> Result<()> {
        // One lock: no reader sees a half-removed account.
        self.lock()?
            .retain(|key, _| !key.belongs_to(owner, account));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(owner: &str, account: i64, kind: SecretKind) -> SecretKey {
        let owner = if owner == "local" {
            OwnerId::local()
        } else {
            OwnerId::new(owner).unwrap()
        };
        SecretKey::new(owner, AccountId(account), kind)
    }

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
        let key = key("local", 7, SecretKind::ImapPassword);
        assert_eq!(key.storage_name(), "owner/local/account/7/imap-password");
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
    fn keys_are_namespaced_by_owner() {
        let store = MemorySecretStore::new();
        let alice = key("user:a", 1, SecretKind::ImapPassword);
        let bob = key("user:b", 1, SecretKind::ImapPassword);
        store.set(&alice, Secret::from("alice")).unwrap();
        assert!(store.get(&bob).unwrap().is_none());
        assert_ne!(alice.storage_name(), bob.storage_name());
        // Bob deleting "his" account 1 leaves Alice's alone.
        store.delete_account(bob.owner(), AccountId(1)).unwrap();
        assert!(store.get(&alice).unwrap().is_some());
    }

    #[test]
    fn delete_account_removes_every_key_of_that_account_only() {
        let store = MemorySecretStore::new();
        for id in [1, 10, 11] {
            store
                .set(
                    &key("local", id, SecretKind::ImapPassword),
                    Secret::from("i"),
                )
                .unwrap();
            store
                .set(
                    &key("local", id, SecretKind::SmtpPassword),
                    Secret::from("s"),
                )
                .unwrap();
        }
        store
            .delete_account(&OwnerId::local(), AccountId(1))
            .unwrap();
        for kind in [SecretKind::ImapPassword, SecretKind::SmtpPassword] {
            assert!(store.get(&key("local", 1, kind)).unwrap().is_none());
        }
        // `account/1/` is not a prefix of `account/10/`.
        for id in [10, 11] {
            assert!(store
                .get(&key("local", id, SecretKind::SmtpPassword))
                .unwrap()
                .is_some());
        }
        assert!(!SecretKey::account_prefix(&OwnerId::local(), AccountId(10))
            .starts_with(&SecretKey::account_prefix(&OwnerId::local(), AccountId(1))));
        store
            .delete_account(&OwnerId::local(), AccountId(1))
            .unwrap();
    }
}
