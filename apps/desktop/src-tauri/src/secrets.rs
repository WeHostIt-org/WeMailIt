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
//! - Synchronous: the engine calls it on Tokio's blocking pool.
//! - Errors never contain a secret or the stored blob (only Windows error codes
//!   and fixed text), `Debug` shows nothing, and buffers holding secrets are
//!   zeroized when dropped.
//!
//! **One Credential Manager call at a time per process.** Windows Credential
//! Manager does not keep concurrent calls apart: on Windows 11 (build 26200),
//! `CredReadW`, `CredWriteW` and `CredDeleteW` running at the same time, from
//! different threads or processes and on *different* target names, lose writes
//! (a credential just written reads back as not found) and bring deleted
//! credentials back later, while every call reports success. So every call of
//! this module, reads included, runs under one process-wide lock, and a
//! read-change-write of an entry holds that lock throughout, whichever store
//! instance makes it. Each write is read back and compared, and each delete is
//! read back and must be gone; otherwise the call fails. Only Windows'
//! `ERROR_NOT_FOUND` counts as "no entry". Other processes calling Credential
//! Manager at the same moment are outside this lock (see `docs/development.md`).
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
        backend::session()
            .read(&format!("{}/availability-check", self.prefix))
            .map(drop)
    }

    fn read_entry(session: &backend::Session, target: &str) -> Result<Option<Entry>> {
        match session.read(target)? {
            Some(blob) => Entry::decode(&blob).map(Some),
            None => Ok(None),
        }
    }
}

impl SecretStore for CredentialManagerStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>> {
        let target = self.target(key.owner(), key.account());
        let session = backend::session();
        let Some(mut entry) = Self::read_entry(&session, &target)? else {
            return Ok(None);
        };
        Ok(entry
            .secrets
            .remove(key.kind().as_str())
            .map(|mut value| Secret::new(std::mem::take(&mut *value))))
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> Result<()> {
        let target = self.target(key.owner(), key.account());
        // Held across the read, the change and the write.
        let session = backend::session();
        let mut entry = match Self::read_entry(&session, &target) {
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
        session.write(&target, &blob)
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        let target = self.target(key.owner(), key.account());
        let session = backend::session();
        let Some(mut entry) = Self::read_entry(&session, &target)? else {
            return Ok(());
        };
        if entry.secrets.remove(key.kind().as_str()).is_none() {
            return Ok(());
        }
        if entry.secrets.is_empty() {
            session.delete(&target)
        } else {
            session.write(&target, &entry.encode()?)
        }
    }

    fn delete_account(&self, owner: &OwnerId, account: AccountId) -> Result<()> {
        let target = self.target(owner, account);
        // One entry per account: one (verified) delete removes every kind at once.
        backend::session().delete(&target)
    }
}

/// Windows Credential Manager through `keyring`'s native backend.
#[cfg(windows)]
mod backend {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use keyring::windows::WinCredential;
    use keyring::Entry;
    use wemailit_core::{Error, Result};
    use zeroize::Zeroizing;

    /// The user name stored with each entry (Credential Manager shows it).
    const USER: &str = "WeMailIt";

    /// One Credential Manager call at a time in this process (see the module
    /// docs of `secrets`): concurrent calls lose writes and undo deletes.
    static CREDENTIAL_MANAGER: Mutex<()> = Mutex::new(());

    /// Exclusive use of Credential Manager within this process, for as long as
    /// it lives. Every call goes through one, so a read-change-write holding a
    /// session cannot interleave with any other call of this process.
    pub(super) struct Session {
        _guard: MutexGuard<'static, ()>,
    }

    /// Waits for and takes the process's Credential Manager session. Do not call
    /// it while holding one (it would wait for itself).
    pub(super) fn session() -> Session {
        // The lock guards no data, only Windows: a panic while holding it
        // leaves nothing inconsistent here, so poisoning is ignored.
        Session {
            _guard: CREDENTIAL_MANAGER
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        }
    }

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

    #[allow(clippy::unused_self)] // `&self` proves the process's session is held.
    impl Session {
        /// The blob of `target`, if it exists. Only Windows' `ERROR_NOT_FOUND`
        /// (`keyring`'s `NoEntry`) means it does not; every other failure is an
        /// error.
        pub(super) fn read(&self, target: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
            match entry(target)?.get_secret() {
                Ok(blob) => Ok(Some(Zeroizing::new(blob))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(err) => Err(map_error(err)),
            }
        }

        /// Creates or replaces `target` with `blob`, then reads it back: an error
        /// unless Credential Manager now holds exactly `blob`.
        pub(super) fn write(&self, target: &str, blob: &[u8]) -> Result<()> {
            entry(target)?.set_secret(blob).map_err(map_error)?;
            match self.read(target)? {
                Some(stored) if stored.as_slice() == blob => Ok(()),
                Some(_) => Err(Error::SecretStore(
                    "Windows Credential Manager kept a different value than the one written"
                        .to_owned(),
                )),
                None => Err(Error::SecretStore(
                    "Windows Credential Manager did not keep the entry just written".to_owned(),
                )),
            }
        }

        /// Removes `target` (a missing entry is not an error), then reads it back:
        /// an error if the entry is still there.
        pub(super) fn delete(&self, target: &str) -> Result<()> {
            match entry(target)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) => return Err(map_error(err)),
            }
            match self.read(target)? {
                None => Ok(()),
                Some(_) => Err(Error::SecretStore(
                    "Windows Credential Manager still holds the entry after deleting it".to_owned(),
                )),
            }
        }
    }
}

/// STUB for targets other than Windows: every call fails as unavailable. The
/// macOS Keychain and Linux Secret Service stores are later work.
#[cfg(not(windows))]
mod backend {
    use wemailit_core::{Error, Result};
    use zeroize::Zeroizing;

    pub(super) struct Session;

    pub(super) fn session() -> Session {
        Session
    }

    fn unavailable() -> Error {
        Error::SecretStore(
            "no credential store is available for the desktop app on this system yet".to_owned(),
        )
    }

    #[allow(clippy::unused_self)] // the same calls as the Windows `Session`
    impl Session {
        pub(super) fn read(&self, _target: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
            Err(unavailable())
        }

        pub(super) fn write(&self, _target: &str, _blob: &[u8]) -> Result<()> {
            Err(unavailable())
        }

        pub(super) fn delete(&self, _target: &str) -> Result<()> {
            Err(unavailable())
        }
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

    /// The real Credential Manager. Every test uses its own unique prefix and a
    /// [`Cleanup`] guard that deletes every entry it may have created, also when
    /// the test fails, and fails the test if anything under the prefix remains.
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

        /// Every Credential Manager target name under `prefix` (`<prefix>/…`),
        /// listed by Windows' own `cmdkey /list` (`keyring` cannot enumerate,
        /// and `CredEnumerateW` needs `unsafe`). Runs under the process's
        /// Credential Manager session, so no other call of this process overlaps
        /// it. Matches the prefix text itself, so the language of `cmdkey`'s
        /// labels does not matter.
        fn targets_under(prefix: &str) -> Vec<String> {
            assert!(prefix.starts_with(TEST_PREFIX_ROOT));
            let _session = backend::session();
            let output = std::process::Command::new("cmdkey")
                .arg("/list")
                .output()
                .expect("cmdkey /list could not be started");
            assert!(output.status.success(), "cmdkey /list failed");
            let needle = format!("{prefix}/");
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.find(&needle).map(|at| line[at..].trim().to_owned()))
                .collect()
        }

        /// Deletes the entries of the listed accounts when dropped, then checks
        /// that the deletes held and that nothing at all is left under the
        /// store's prefix; panics (failing the test) if anything remains.
        struct Cleanup<'a> {
            store: &'a CredentialManagerStore,
            accounts: Vec<(OwnerId, AccountId)>,
        }

        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let mut problems = Vec::new();
                {
                    let session = backend::session();
                    for (owner, account) in &self.accounts {
                        let target = self.store.target(owner, *account);
                        if let Err(err) = session.delete(&target) {
                            problems.push(format!("{target}: {err}"));
                        }
                    }
                }
                for target in targets_under(&self.store.prefix) {
                    problems.push(format!("{target}: still listed by cmdkey"));
                }
                if problems.is_empty() {
                    return;
                }
                let message = format!("test entries remain: {}", problems.join("; "));
                if std::thread::panicking() {
                    eprintln!("{message}");
                } else {
                    panic!("{message}");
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
            backend::session()
                .read(&store.target(&OwnerId::local(), AccountId(account)))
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
            let blob = backend::session()
                .read(&store.target(&OwnerId::local(), AccountId(1)))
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
            backend::session()
                .write(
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

        /// Regression test for leaked and resurrected entries: concurrent calls
        /// (different threads, different store instances with the same prefix,
        /// different and shared accounts, reads mixed with writes and deletes)
        /// must each see the right result, lose no update, and leave nothing
        /// behind. Before every call went through one process-wide session,
        /// Windows lost writes and brought deleted entries back under exactly
        /// this kind of load.
        #[test]
        fn concurrent_use_loses_nothing_and_leaves_nothing_behind() {
            use std::time::{Duration, Instant};

            const OWN_ACCOUNTS: i64 = 6;
            const SHARED: i64 = 100;
            const NEVER_WRITTEN: i64 = 101;
            let prefix = test_prefix();
            let stores: Vec<CredentialManagerStore> = (0..3)
                .map(|_| CredentialManagerStore::with_prefix(prefix.clone()))
                .collect();
            let guard_store = CredentialManagerStore::with_prefix(prefix.clone());
            let _cleanup = Cleanup {
                store: &guard_store,
                accounts: (1..=OWN_ACCOUNTS)
                    .chain([SHARED, NEVER_WRITTEN])
                    .map(|id| (OwnerId::local(), AccountId(id)))
                    .collect(),
            };
            let deadline = Instant::now() + Duration::from_secs(3);
            let go_on = |round: u32| round < 2 || Instant::now() < deadline;

            std::thread::scope(|scope| {
                // Each account's own full cycle, on three store instances.
                for id in 1..=OWN_ACCOUNTS {
                    let store = &stores[usize::try_from(id).unwrap() % stores.len()];
                    scope.spawn(move || {
                        let imap = key(id, SecretKind::ImapPassword);
                        let smtp = key(id, SecretKind::SmtpPassword);
                        let mut round = 0;
                        while go_on(round) {
                            let (i, s) = (format!("i{id}-{round}"), format!("s{id}-{round}"));
                            store.set(&imap, Secret::from(i.as_str())).unwrap();
                            store.set(&smtp, Secret::from(s.as_str())).unwrap();
                            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), i);
                            assert_eq!(store.get(&smtp).unwrap().unwrap().expose(), s);
                            store.delete(&imap).unwrap();
                            assert!(store.get(&imap).unwrap().is_none());
                            assert_eq!(store.get(&smtp).unwrap().unwrap().expose(), s);
                            store
                                .delete_account(&OwnerId::local(), AccountId(id))
                                .unwrap();
                            assert!(store.get(&imap).unwrap().is_none());
                            assert!(store.get(&smtp).unwrap().is_none());
                            assert!(!exists(store, id));
                            round += 1;
                        }
                    });
                }
                // One account changed by two instances at once, one kind each:
                // a lost read-change-write would bring back the other's old value.
                for (n, kind) in [SecretKind::ImapPassword, SecretKind::SmtpPassword]
                    .into_iter()
                    .enumerate()
                {
                    let store = &stores[n];
                    scope.spawn(move || {
                        let shared = key(SHARED, kind);
                        let mut round = 0;
                        while go_on(round) {
                            let value = format!("{}-{round}", kind.as_str());
                            store.set(&shared, Secret::from(value.as_str())).unwrap();
                            assert_eq!(store.get(&shared).unwrap().unwrap().expose(), value);
                            round += 1;
                        }
                    });
                }
                // Reads of an entry that never exists, and the start-up check.
                let reader = &stores[2];
                scope.spawn(move || {
                    let mut round = 0;
                    while go_on(round) {
                        reader.check_available().unwrap();
                        assert!(reader
                            .get(&key(NEVER_WRITTEN, SecretKind::ImapPassword))
                            .unwrap()
                            .is_none());
                        round += 1;
                    }
                });
            });

            // Both kinds of the shared account survived each other's writes.
            for kind in [SecretKind::ImapPassword, SecretKind::SmtpPassword] {
                assert!(stores[0].get(&key(SHARED, kind)).unwrap().is_some());
            }
            stores[1]
                .delete_account(&OwnerId::local(), AccountId(SHARED))
                .unwrap();
            for id in (1..=OWN_ACCOUNTS).chain([SHARED, NEVER_WRITTEN]) {
                assert!(!exists(&guard_store, id), "account {id} remains");
            }
            assert_eq!(targets_under(&prefix), Vec::<String>::new());
        }
    }
}
