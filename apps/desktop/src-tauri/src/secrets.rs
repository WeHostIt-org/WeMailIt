//! Account passwords in Windows Credential Manager: [`CredentialManagerStore`],
//! the desktop app's [`SecretStore`].
//!
//! Follows the "Secret Store Contract" in `docs/development.md`:
//!
//! - **One entry per account**, holding every kind of secret of that account
//!   (IMAP password, SMTP password, any kind added later) as one serialised map,
//!   so [`SecretStore::delete_account`] is a single Credential Manager delete.
//! - The entry is a *generic* credential whose target name is
//!   `<prefix>/<owner>/<account id>`, with the prefix [`PRODUCT_PREFIX`]
//!   (`WeMailIt/local/7`). Tests use their own prefix.
//! - The blob is JSON, `{"v":1,"secrets":{"imap-password":"…"}}`, at most
//!   [`MAX_ENTRY_BYTES`] (Credential Manager's limit for a generic credential's
//!   blob, `CRED_MAX_CREDENTIAL_BLOB_SIZE`). A value that would not fit is refused
//!   with a clear error and the stored entry is left as it was.
//! - Synchronous: the engine calls it on Tokio's blocking pool. Changing one kind
//!   reads, changes and rewrites the account's entry under a lock, so two writes in
//!   this process cannot lose each other's change (the instance lock keeps a
//!   second process away).
//! - Errors never contain a secret or the stored blob (only Windows error codes
//!   and fixed text), `Debug` shows nothing, and buffers holding secrets are
//!   zeroized when dropped.
//!
//! **Persistence.** `keyring` 3 writes every credential with
//! `CRED_PERSIST_ENTERPRISE`: stored for this Windows user on this machine, and
//! in addition copied with a *roaming* user profile on a domain that has one. It
//! offers no way to choose `CRED_PERSIST_LOCAL_MACHINE`, and calling `CredWriteW`
//! directly needs `unsafe`, which the workspace forbids. See `docs/development.md`.
//!
//! On targets other than Windows the store is a stub whose every call fails as
//! unavailable: the macOS and Linux stores come later.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use wemailit_core::model::AccountId;
use wemailit_core::{Error, OwnerId, Result, Secret, SecretKey, SecretStore};
use zeroize::Zeroizing;

/// The target-name prefix of the app's entries.
pub const PRODUCT_PREFIX: &str = "WeMailIt";

/// Largest serialised entry, in bytes: Credential Manager's limit for the blob of
/// a generic credential (`CRED_MAX_CREDENTIAL_BLOB_SIZE`, 5 × 512).
pub const MAX_ENTRY_BYTES: usize = 5 * 512;

/// Version of the serialised entry.
const ENTRY_VERSION: u8 = 1;

/// Account passwords in Windows Credential Manager (see the module docs).
pub struct CredentialManagerStore {
    prefix: String,
    /// Serialises read-change-write of entries within this process.
    write: Mutex<()>,
}

impl fmt::Debug for CredentialManagerStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialManagerStore")
            .finish_non_exhaustive()
    }
}

impl Default for CredentialManagerStore {
    fn default() -> Self {
        Self::new()
    }
}

/// The serialised entry of one account.
#[derive(Serialize, Deserialize)]
struct Entry {
    v: u8,
    /// Kind name ([`wemailit_core::SecretKind::as_str`]) to value. Kinds this
    /// version does not know are kept as they are.
    secrets: BTreeMap<String, Zeroizing<String>>,
}

impl Entry {
    fn empty() -> Self {
        Self {
            v: ENTRY_VERSION,
            secrets: BTreeMap::new(),
        }
    }

    fn decode(blob: &[u8]) -> Result<Self> {
        let entry: Self = serde_json::from_slice(blob).map_err(|_| unreadable())?;
        if entry.v != ENTRY_VERSION {
            return Err(unreadable());
        }
        Ok(entry)
    }

    fn encode(&self) -> Result<Zeroizing<Vec<u8>>> {
        let blob = Zeroizing::new(
            serde_json::to_vec(self)
                .map_err(|_| store_error("the passwords could not be prepared for storing"))?,
        );
        if blob.len() > MAX_ENTRY_BYTES {
            return Err(store_error(&format!(
                "the passwords of this account are too long for Windows Credential Manager \
                 (at most {MAX_ENTRY_BYTES} bytes per account, stored as {} bytes)",
                blob.len()
            )));
        }
        Ok(blob)
    }
}

fn store_error(message: &str) -> Error {
    Error::SecretStore(message.to_owned())
}

fn unreadable() -> Error {
    store_error("the Windows Credential Manager entry of this account could not be read")
}

impl CredentialManagerStore {
    /// The app's store, with the [`PRODUCT_PREFIX`] target names.
    pub fn new() -> Self {
        Self::with_prefix(PRODUCT_PREFIX)
    }

    /// A store whose entries are named `<prefix>/<owner>/<account>`. Tests use a
    /// prefix of their own so they never touch the app's entries.
    pub fn with_prefix(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            write: Mutex::new(()),
        }
    }

    /// The target name of `account`'s entry.
    pub fn target(&self, owner: &OwnerId, account: AccountId) -> String {
        format!("{}/{}/{}", self.prefix, owner.as_str(), account.0)
    }

    /// Checks that Credential Manager can be used, by looking up an entry that
    /// does not exist. For the start-up check.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when Credential Manager is not available (always on
    /// targets other than Windows).
    pub fn check_available(&self) -> Result<()> {
        backend::read(&format!("{}/availability-check", self.prefix)).map(drop)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.write
            .lock()
            .map_err(|_| store_error("the secret store lock is poisoned"))
    }

    fn read_entry(target: &str) -> Result<Option<Entry>> {
        match backend::read(target)? {
            Some(blob) => Entry::decode(&blob).map(Some),
            None => Ok(None),
        }
    }
}

impl SecretStore for CredentialManagerStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>> {
        let target = self.target(key.owner(), key.account());
        let Some(mut entry) = Self::read_entry(&target)? else {
            return Ok(None);
        };
        Ok(entry
            .secrets
            .remove(key.kind().as_str())
            .map(|mut value| Secret::new(std::mem::take(&mut *value))))
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> Result<()> {
        let target = self.target(key.owner(), key.account());
        let _guard = self.lock()?;
        let mut entry = match Self::read_entry(&target) {
            Ok(entry) => entry.unwrap_or_else(Entry::empty),
            Err(err) => {
                // An entry this version cannot read (damaged, or written by a
                // newer version) is replaced: otherwise the password could never
                // be stored again. Its other kinds are lost; the person enters
                // them again.
                tracing::warn!(
                    account = key.account().0,
                    %err,
                    "replacing an unreadable Credential Manager entry"
                );
                Entry::empty()
            }
        };
        entry.secrets.insert(
            key.kind().as_str().to_owned(),
            Zeroizing::new(secret.expose().to_owned()),
        );
        let blob = entry.encode()?;
        backend::write(&target, &blob)
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        let target = self.target(key.owner(), key.account());
        let _guard = self.lock()?;
        let Some(mut entry) = Self::read_entry(&target)? else {
            return Ok(());
        };
        if entry.secrets.remove(key.kind().as_str()).is_none() {
            return Ok(());
        }
        if entry.secrets.is_empty() {
            backend::delete(&target)
        } else {
            backend::write(&target, &entry.encode()?)
        }
    }

    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> Result<()> {
        let target = self.target(owner, account);
        let _guard = self.lock()?;
        // One entry per account: one delete removes every kind at once.
        backend::delete(&target)
    }
}

/// Windows Credential Manager through `keyring`'s native backend.
#[cfg(windows)]
mod backend {
    use keyring::windows::WinCredential;
    use keyring::Entry;
    use wemailit_core::{Error, Result};
    use zeroize::Zeroizing;

    /// The user name stored with each entry (Credential Manager shows it).
    const USER: &str = "WeMailIt";

    fn entry(target: &str) -> Result<Entry> {
        let credential =
            WinCredential::new_with_target(Some(target), "WeMailIt", USER).map_err(map_error)?;
        Ok(Entry::new_with_credential(Box::new(credential)))
    }

    /// Maps a `keyring` error to fixed text plus, for platform failures, the
    /// Windows error code. Never the blob (`BadEncoding` carries it).
    fn map_error(err: keyring::Error) -> Error {
        let message = match err {
            keyring::Error::NoStorageAccess(cause) => {
                format!("Windows Credential Manager is not available ({cause})")
            }
            keyring::Error::PlatformFailure(cause) => {
                format!("Windows Credential Manager failed ({cause})")
            }
            keyring::Error::TooLong(attribute, limit) => format!(
                "the {attribute} is too long for Windows Credential Manager (at most {limit})"
            ),
            keyring::Error::Invalid(attribute, _) => {
                format!("invalid {attribute} for Windows Credential Manager")
            }
            keyring::Error::BadEncoding(_) => {
                "the Windows Credential Manager entry could not be read".to_owned()
            }
            _ => "Windows Credential Manager failed".to_owned(),
        };
        Error::SecretStore(message)
    }

    /// The blob of `target`, if it exists.
    pub(super) fn read(target: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
        match entry(target)?.get_secret() {
            Ok(blob) => Ok(Some(Zeroizing::new(blob))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(map_error(err)),
        }
    }

    /// Creates or replaces `target` with `blob`.
    pub(super) fn write(target: &str, blob: &[u8]) -> Result<()> {
        entry(target)?.set_secret(blob).map_err(map_error)
    }

    /// Removes `target`; a missing entry is not an error.
    pub(super) fn delete(target: &str) -> Result<()> {
        match entry(target)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_error(err)),
        }
    }
}

/// STUB for targets other than Windows: every call fails as unavailable. The
/// macOS Keychain and Linux Secret Service stores are later work.
#[cfg(not(windows))]
mod backend {
    use wemailit_core::{Error, Result};
    use zeroize::Zeroizing;

    fn unavailable() -> Error {
        Error::SecretStore(
            "no credential store is available for the desktop app on this system yet".to_owned(),
        )
    }

    pub(super) fn read(_target: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
        Err(unavailable())
    }

    pub(super) fn write(_target: &str, _blob: &[u8]) -> Result<()> {
        Err(unavailable())
    }

    pub(super) fn delete(_target: &str) -> Result<()> {
        Err(unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_nothing() {
        let store = CredentialManagerStore::with_prefix("WeMailIt-Test-debug");
        let shown = format!("{store:?} {store:#?}");
        assert!(!shown.contains("WeMailIt-Test-debug"), "{shown}");
        assert!(shown.contains("CredentialManagerStore"));
    }

    #[test]
    fn target_names() {
        let store = CredentialManagerStore::new();
        assert_eq!(
            store.target(&OwnerId::local(), AccountId(7)),
            "WeMailIt/local/7"
        );
        // Account 1 is not a prefix of account 10's entry name in a way that
        // matters: entries are looked up by exact name.
        assert_ne!(
            store.target(&OwnerId::local(), AccountId(1)),
            store.target(&OwnerId::local(), AccountId(10))
        );
    }

    #[test]
    fn unknown_kinds_survive_a_round_trip_through_the_encoding() {
        let blob = br#"{"v":1,"secrets":{"imap-password":"a","future-kind":"b"}}"#;
        let entry = Entry::decode(blob).unwrap();
        assert_eq!(entry.secrets.len(), 2);
        let again = Entry::decode(&entry.encode().unwrap()).unwrap();
        assert_eq!(again.secrets["future-kind"].as_str(), "b");
        assert_eq!(again.secrets["imap-password"].as_str(), "a");
        assert!(Entry::decode(br#"{"v":2,"secrets":{}}"#).is_err());
        assert!(Entry::decode(b"not json").is_err());
    }

    #[test]
    fn decode_errors_do_not_contain_the_blob() {
        let err = Entry::decode(br#"{"v":1,"secrets":{"imap-password":"hunter2"#)
            .err()
            .unwrap()
            .to_string();
        assert!(!err.contains("hunter2"), "{err}");
    }

    /// The real Credential Manager. Every test uses its own random prefix and a
    /// [`Cleanup`] guard that deletes every entry it may have created, also when
    /// the test fails.
    #[cfg(windows)]
    mod credential_manager {
        use super::*;
        use wemailit_core::SecretKind;

        /// The root of every test prefix; never the app's [`PRODUCT_PREFIX`].
        const TEST_PREFIX_ROOT: &str = "WeMailIt-Test";

        /// A unique test-only prefix, `WeMailIt-Test-<pid>-<nanos>-<n>`.
        fn test_prefix() -> String {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            format!(
                "{}-{}-{nanos}-{}",
                TEST_PREFIX_ROOT,
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )
        }

        /// Deletes the entries of the listed accounts when dropped.
        struct Cleanup<'a> {
            store: &'a CredentialManagerStore,
            accounts: Vec<(OwnerId, AccountId)>,
        }

        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                for (owner, account) in &self.accounts {
                    let target = self.store.target(owner, *account);
                    if let Err(err) = backend::delete(&target) {
                        eprintln!("could not remove test entry {target}: {err}");
                    }
                }
            }
        }

        fn setup(accounts: &[i64]) -> (CredentialManagerStore, Vec<(OwnerId, AccountId)>) {
            let store = CredentialManagerStore::with_prefix(test_prefix());
            let list = accounts
                .iter()
                .map(|id| (OwnerId::local(), AccountId(*id)))
                .collect();
            (store, list)
        }

        fn key(account: i64, kind: SecretKind) -> SecretKey {
            SecretKey::new(OwnerId::local(), AccountId(account), kind)
        }

        fn exists(store: &CredentialManagerStore, account: i64) -> bool {
            backend::read(&store.target(&OwnerId::local(), AccountId(account)))
                .unwrap()
                .is_some()
        }

        #[test]
        fn round_trip_for_each_kind_in_one_entry() {
            let (store, accounts) = setup(&[1]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            store.check_available().unwrap();
            let imap = key(1, SecretKind::ImapPassword);
            let smtp = key(1, SecretKind::SmtpPassword);
            assert!(store.get(&imap).unwrap().is_none());
            store.set(&imap, Secret::from("imap-pässwörd ✓")).unwrap();
            assert!(store.get(&smtp).unwrap().is_none());
            store
                .set(&smtp, Secret::from("smtp \"quoted\" \\ pw"))
                .unwrap();
            assert_eq!(
                store.get(&imap).unwrap().unwrap().expose(),
                "imap-pässwörd ✓"
            );
            assert_eq!(
                store.get(&smtp).unwrap().unwrap().expose(),
                "smtp \"quoted\" \\ pw"
            );
            // Both kinds live in the one entry of the account.
            let blob = backend::read(&store.target(&OwnerId::local(), AccountId(1)))
                .unwrap()
                .unwrap();
            let entry = Entry::decode(&blob).unwrap();
            assert_eq!(entry.secrets.len(), 2);
            // Deleting one kind keeps the other; deleting the last removes the entry.
            store.delete(&imap).unwrap();
            assert!(store.get(&imap).unwrap().is_none());
            assert!(store.get(&smtp).unwrap().is_some());
            store.delete(&imap).unwrap();
            store.delete(&smtp).unwrap();
            assert!(!exists(&store, 1));
        }

        #[test]
        fn overwrite_replaces_the_value() {
            let (store, accounts) = setup(&[2]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let imap = key(2, SecretKind::ImapPassword);
            store.set(&imap, Secret::from("first")).unwrap();
            store.set(&imap, Secret::from("second")).unwrap();
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), "second");
        }

        #[test]
        fn missing_entries_are_none_and_deleting_them_is_fine() {
            let (store, accounts) = setup(&[3]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let imap = key(3, SecretKind::ImapPassword);
            assert!(store.get(&imap).unwrap().is_none());
            store.delete(&imap).unwrap();
            store
                .delete_account(&OwnerId::local(), AccountId(3))
                .unwrap();
            assert!(!exists(&store, 3));
        }

        #[test]
        fn accounts_are_isolated_and_delete_account_removes_only_that_account() {
            let (store, accounts) = setup(&[1, 10, 11]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            for id in [1, 10, 11] {
                store
                    .set(
                        &key(id, SecretKind::ImapPassword),
                        Secret::from(format!("i{id}")),
                    )
                    .unwrap();
                store
                    .set(
                        &key(id, SecretKind::SmtpPassword),
                        Secret::from(format!("s{id}")),
                    )
                    .unwrap();
            }
            assert_eq!(
                store
                    .get(&key(10, SecretKind::ImapPassword))
                    .unwrap()
                    .unwrap()
                    .expose(),
                "i10"
            );
            store
                .delete_account(&OwnerId::local(), AccountId(1))
                .unwrap();
            assert!(!exists(&store, 1));
            for kind in [SecretKind::ImapPassword, SecretKind::SmtpPassword] {
                assert!(store.get(&key(1, kind)).unwrap().is_none());
            }
            for id in [10, 11] {
                assert_eq!(
                    store
                        .get(&key(id, SecretKind::SmtpPassword))
                        .unwrap()
                        .unwrap()
                        .expose(),
                    format!("s{id}")
                );
            }
            // Another prefix (another store) sees none of them.
            let other = CredentialManagerStore::with_prefix(test_prefix());
            assert!(other
                .get(&key(10, SecretKind::ImapPassword))
                .unwrap()
                .is_none());
        }

        #[test]
        fn the_size_boundary_is_enforced_and_errors_hide_the_value() {
            let (store, accounts) = setup(&[4]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let imap = key(4, SecretKind::ImapPassword);
            // Bytes the entry takes around an empty IMAP password.
            let mut probe = Entry::empty();
            probe
                .secrets
                .insert("imap-password".to_owned(), Zeroizing::new(String::new()));
            let overhead = serde_json::to_vec(&probe).unwrap().len();
            let fits = "p".repeat(MAX_ENTRY_BYTES - overhead);
            store.set(&imap, Secret::from(fits.as_str())).unwrap();
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), fits);

            let marker = "TOO-LONG-SECRET-MARKER";
            let too_long = format!(
                "{marker}{}",
                "q".repeat(MAX_ENTRY_BYTES - overhead + 1 - marker.len())
            );
            let err = store
                .set(&imap, Secret::from(too_long.as_str()))
                .unwrap_err();
            let text = format!("{err} {err:?}");
            assert!(text.contains("too long"), "{text}");
            assert!(!text.contains(marker), "{text}");
            // The stored entry is unchanged.
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), fits);

            // A second kind that pushes the entry over is refused too.
            let smtp = key(4, SecretKind::SmtpPassword);
            let err = store.set(&smtp, Secret::from("x")).unwrap_err();
            assert!(err.to_string().contains("too long"), "{err}");
            assert!(store.get(&smtp).unwrap().is_none());
        }

        #[test]
        fn an_unreadable_entry_is_an_error_on_read_and_replaced_on_write() {
            let (store, accounts) = setup(&[5]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let target = store.target(&OwnerId::local(), AccountId(5));
            backend::write(
                &target,
                b"{\"v\":1,\"secrets\":{\"imap-password\":\"hunter2",
            )
            .unwrap();
            let imap = key(5, SecretKind::ImapPassword);
            let err = store.get(&imap).unwrap_err();
            let text = format!("{err} {err:?}");
            assert!(!text.contains("hunter2"), "{text}");
            store.set(&imap, Secret::from("fresh")).unwrap();
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), "fresh");
        }
    }
}
