//! Account passwords in Windows Credential Manager: [`CredentialManagerStore`],
//! the desktop app's [`SecretStore`].
//!
//! Follows the "Secret Store Contract" in `docs/development.md`:
//!
//! - **One entry per account**, holding every kind of secret of that account
//!   (IMAP password, SMTP password, any kind added later) as one serialised map,
//!   so [`SecretStore::delete_account`] is a single Credential Manager delete.
//! - The entry is a *generic* credential whose target name is
//!   `<prefix>/<store id>/<owner>/<account id>`, with the prefix
//!   [`PRODUCT_PREFIX`] (`WeMailIt/3f…9a/local/7`). Tests use their own prefix.
//! - **The store id binds every entry to one mail database.** Account ids restart
//!   at 1 in every `mail.db`, so without it two databases under one Windows
//!   profile (a development data directory beside the installed app, a restored
//!   backup, a roaming profile whose credentials roam but whose database does
//!   not) would share `WeMailIt/local/1`, and one account would log in to its
//!   mail server with another's password. The store id is the engine's random
//!   128-bit per-database identifier ([`wemailit_core::Engine::store_id`]). The
//!   store needs it before it is used, and the engine needs the store to open, so
//!   a store starts **unbound**: every operation fails until
//!   [`CredentialManagerStore::bind_store`] has set the id once, which the host
//!   does right after the engine opened and before anything else can reach the
//!   engine (see `engine_host::open`). Opening the engine never touches secrets.
//! - The entry does **not** carry the account's mail server or login name to
//!   check in [`SecretStore::get`]: the trait passes only the owner, account id
//!   and kind, so the store has nothing to compare such a binding with. The store
//!   id in the target name is what keeps databases apart.
//! - No migration: entries named `WeMailIt/<owner>/<account id>` (before the
//!   store id) are never read; no released version wrote any.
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
use std::sync::OnceLock;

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
    /// The mail database's identifier, set once by [`Self::bind_store`].
    store_id: OnceLock<String>,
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

    /// An unbound store whose entries will be named
    /// `<prefix>/<store id>/<owner>/<account>`. Tests use a prefix of their own so
    /// they never touch the app's entries.
    pub fn with_prefix(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
            store_id: OnceLock::new(),
        }
    }

    /// Binds the store to one mail database: `store_id` is
    /// [`wemailit_core::Engine::store_id`], 32 lower-case hex digits. Until this is
    /// called every [`SecretStore`] operation fails. Binding again to the same id
    /// is allowed; to another id it is refused (a store serves one database).
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] for an id of another form, or a second, different id.
    pub fn bind_store(&self, store_id: &str) -> Result<()> {
        if store_id.len() != 32
            || !store_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(store_error(
                "the mail database's identifier has an unexpected form",
            ));
        }
        if self.store_id.get_or_init(|| store_id.to_owned()) == store_id {
            Ok(())
        } else {
            Err(store_error(
                "the password store is already bound to another mail database",
            ))
        }
    }

    /// The target name of `account`'s entry.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] while the store is not bound to a database yet.
    pub fn target(&self, owner: &OwnerId, account: AccountId) -> Result<String> {
        let store = self.store_id.get().ok_or_else(|| {
            store_error("the password store is not ready yet (no mail database is open)")
        })?;
        Ok(format!(
            "{}/{store}/{}/{}",
            self.prefix,
            owner.as_str(),
            account.0
        ))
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
        let target = self.target(key.owner(), key.account())?;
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
        let target = self.target(key.owner(), key.account())?;
        // Held across the read, the change and the write.
        let session = backend::session();
        // A failure to read is returned and nothing is written: only an entry
        // that exists and cannot be decoded is replaced. "Not found" is read
        // once more before it is believed: Credential Manager has answered it
        // for an entry that exists (see the module docs), and writing an empty
        // entry then would drop the account's other kind of password.
        let first = match session.read(&target)? {
            Some(blob) => Some(blob),
            None => session.read(&target)?,
        };
        let mut entry = match first {
            None => Entry::empty(),
            Some(blob) => match Entry::decode(&blob) {
                Ok(entry) => entry,
                Err(err) => {
                    // An entry this version cannot read (damaged, or written by
                    // a newer version) is replaced: otherwise the password could
                    // never be stored again. Its other kinds are lost; the
                    // person enters them again.
                    tracing::warn!(
                        account = key.account().0,
                        %err,
                        "replacing an unreadable Credential Manager entry"
                    );
                    Entry::empty()
                }
            },
        };
        entry.secrets.insert(
            key.kind().as_str().to_owned(),
            Zeroizing::new(secret.expose().to_owned()),
        );
        let blob = entry.encode()?;
        session.write(&target, &blob)
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        let target = self.target(key.owner(), key.account())?;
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
        let target = self.target(owner, account)?;
        // One entry per account: one (verified) delete removes every kind at once.
        backend::session().delete(&target)
    }
}

/// The device token of a linked app (`docs/desktop-link.md`) and the server it
/// belongs to: one entry per mail database, kept only in the operating
/// system's secret store. Synchronous and may block, like [`SecretStore`].
pub trait DeviceTokenStore: Send + Sync + fmt::Debug + 'static {
    /// The stored token and the server address it was issued by, if any.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when the store cannot be read.
    fn device_token(&self) -> Result<Option<StoredDeviceToken>>;

    /// Stores `token` for `server`, replacing what was there.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when the store cannot be written.
    fn set_device_token(&self, server: &str, token: Secret) -> Result<()>;

    /// Removes the token (a missing one is not an error).
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when the store cannot be written.
    fn delete_device_token(&self) -> Result<()>;

    /// The seal of `server-link.json` ([`LinkSeal`]), in an entry of its own
    /// next to the token's, so removing the token's entry leaves it.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when the store cannot be read.
    fn link_seal(&self) -> Result<Option<LinkSeal>>;

    /// Stores the seal, replacing what was there.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] when the store cannot be written.
    fn set_link_seal(&self, seal: &LinkSeal) -> Result<()>;
}

/// What keeps `server-link.json` honest (`crate::server_link::saved`): the
/// key of the file's keyed check (HMAC-SHA256), and a copy of the link's
/// lock state (the guard), the stricter of which wins at start.
#[derive(Clone)]
pub struct LinkSeal {
    /// The key, 64 hex digits. Never shown or logged.
    pub key: Secret,
    /// The guard, as JSON (`crate::server_link::saved::Guard`), when linked.
    pub guard: Option<String>,
}

impl fmt::Debug for LinkSeal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkSeal").finish_non_exhaustive()
    }
}

/// The serialised seal entry.
#[derive(Serialize, Deserialize)]
struct SealEntry {
    v: u8,
    key: Zeroizing<String>,
    #[serde(default)]
    guard: Option<String>,
}

/// What [`DeviceTokenStore::device_token`] returns.
#[derive(Debug, Clone)]
pub struct StoredDeviceToken {
    /// The server address (`https://host[:port]`) that issued the token.
    pub server: String,
    /// The token.
    pub token: Secret,
}

/// The serialised device-token entry.
#[derive(Serialize, Deserialize)]
struct DeviceEntry {
    v: u8,
    server: String,
    token: Zeroizing<String>,
}

impl CredentialManagerStore {
    /// The target name of the device-token entry:
    /// `<prefix>/<store id>/device-link`.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] while the store is not bound to a database yet.
    pub fn device_target(&self) -> Result<String> {
        let store = self.store_id.get().ok_or_else(|| {
            store_error("the password store is not ready yet (no mail database is open)")
        })?;
        Ok(format!("{}/{store}/device-link", self.prefix))
    }

    /// The target name of the seal entry: `<prefix>/<store id>/device-link-seal`.
    ///
    /// # Errors
    ///
    /// [`Error::SecretStore`] while the store is not bound to a database yet.
    pub fn seal_target(&self) -> Result<String> {
        Ok(format!("{}-seal", self.device_target()?))
    }
}

impl DeviceTokenStore for CredentialManagerStore {
    fn device_token(&self) -> Result<Option<StoredDeviceToken>> {
        let target = self.device_target()?;
        let session = backend::session();
        let Some(blob) = session.read(&target)? else {
            return Ok(None);
        };
        let mut entry: DeviceEntry = serde_json::from_slice(&blob)
            .map_err(|_| store_error("the WeMailIt server entry could not be read"))?;
        if entry.v != ENTRY_VERSION {
            return Err(store_error("the WeMailIt server entry could not be read"));
        }
        Ok(Some(StoredDeviceToken {
            server: std::mem::take(&mut entry.server),
            token: Secret::new(std::mem::take(&mut *entry.token)),
        }))
    }

    fn set_device_token(&self, server: &str, token: Secret) -> Result<()> {
        let target = self.device_target()?;
        let entry = DeviceEntry {
            v: ENTRY_VERSION,
            server: server.to_owned(),
            token: Zeroizing::new(token.expose().to_owned()),
        };
        let blob = Zeroizing::new(
            serde_json::to_vec(&entry)
                .map_err(|_| store_error("the device token could not be prepared for storing"))?,
        );
        if blob.len() > MAX_ENTRY_BYTES {
            return Err(store_error(
                "the device token is too long for Windows Credential Manager",
            ));
        }
        backend::session().write(&target, &blob)
    }

    fn delete_device_token(&self) -> Result<()> {
        let target = self.device_target()?;
        backend::session().delete(&target)
    }

    fn link_seal(&self) -> Result<Option<LinkSeal>> {
        let target = self.seal_target()?;
        let session = backend::session();
        let Some(blob) = session.read(&target)? else {
            return Ok(None);
        };
        let mut entry: SealEntry = serde_json::from_slice(&blob)
            .map_err(|_| store_error("the WeMailIt server seal could not be read"))?;
        if entry.v != ENTRY_VERSION {
            return Err(store_error("the WeMailIt server seal could not be read"));
        }
        Ok(Some(LinkSeal {
            key: Secret::new(std::mem::take(&mut *entry.key)),
            guard: entry.guard.take(),
        }))
    }

    fn set_link_seal(&self, seal: &LinkSeal) -> Result<()> {
        let target = self.seal_target()?;
        let entry = SealEntry {
            v: ENTRY_VERSION,
            key: Zeroizing::new(seal.key.expose().to_owned()),
            guard: seal.guard.clone(),
        };
        let blob = Zeroizing::new(
            serde_json::to_vec(&entry)
                .map_err(|_| store_error("the WeMailIt server seal could not be prepared"))?,
        );
        if blob.len() > MAX_ENTRY_BYTES {
            return Err(store_error(
                "the WeMailIt server seal is too long for Windows Credential Manager",
            ));
        }
        backend::session().write(&target, &blob)
    }
}

/// A [`DeviceTokenStore`] in process memory (tests).
#[cfg(test)]
#[derive(Default)]
pub struct MemoryDeviceTokenStore {
    entry: std::sync::Mutex<Option<(String, Secret)>>,
    seal: std::sync::Mutex<Option<LinkSeal>>,
    /// Every write fails while set.
    pub fail: std::sync::atomic::AtomicBool,
    /// Every read of the token fails while set.
    pub fail_reads: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl MemoryDeviceTokenStore {
    /// Removes the seal (someone deleted its entry).
    ///
    /// # Panics
    ///
    /// When a test panicked while holding the store.
    pub fn delete_seal(&self) {
        *self.seal.lock().unwrap() = None;
    }

    /// Damages the seal's state (it no longer reads).
    ///
    /// # Panics
    ///
    /// When a test panicked while holding the store.
    pub fn damage_seal(&self) {
        if let Some(seal) = self.seal.lock().unwrap().as_mut() {
            seal.guard = Some("{not json".to_owned());
        }
    }

    /// The guard as stored.
    ///
    /// # Panics
    ///
    /// When a test panicked while holding the store.
    pub fn guard(&self) -> Option<String> {
        self.seal
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|s| s.guard.clone())
    }
}

#[cfg(test)]
impl fmt::Debug for MemoryDeviceTokenStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemoryDeviceTokenStore")
    }
}

#[cfg(test)]
impl DeviceTokenStore for MemoryDeviceTokenStore {
    fn device_token(&self) -> Result<Option<StoredDeviceToken>> {
        if self.fail_reads.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(store_error("test: the store refuses reads"));
        }
        Ok(self
            .entry
            .lock()
            .unwrap()
            .as_ref()
            .map(|(server, token)| StoredDeviceToken {
                server: server.clone(),
                token: token.clone(),
            }))
    }

    fn set_device_token(&self, server: &str, token: Secret) -> Result<()> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(store_error("test: the store refuses writes"));
        }
        *self.entry.lock().unwrap() = Some((server.to_owned(), token));
        Ok(())
    }

    fn delete_device_token(&self) -> Result<()> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(store_error("test: the store refuses writes"));
        }
        *self.entry.lock().unwrap() = None;
        Ok(())
    }

    fn link_seal(&self) -> Result<Option<LinkSeal>> {
        Ok(self.seal.lock().unwrap().clone())
    }

    fn set_link_seal(&self, seal: &LinkSeal) -> Result<()> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(store_error("test: the store refuses writes"));
        }
        *self.seal.lock().unwrap() = Some(seal.clone());
        Ok(())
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

    #[cfg(test)]
    thread_local! {
        /// Tests only: the next [`Session::read`] on this thread fails as a
        /// Credential Manager error would (no other way to provoke one).
        pub(super) static FAIL_NEXT_READ: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
        /// Tests only: the next [`Session::read`] on this thread answers "not
        /// found" without asking Windows, as Credential Manager sometimes does
        /// for an entry that exists.
        pub(super) static MISS_NEXT_READ: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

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
            #[cfg(test)]
            if FAIL_NEXT_READ.with(|fail| fail.replace(false)) {
                return Err(Error::SecretStore(
                    "Windows Credential Manager failed (test)".to_owned(),
                ));
            }
            #[cfg(test)]
            if MISS_NEXT_READ.with(|miss| miss.replace(false)) {
                return Ok(None);
            }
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

/// One test at a time on this machine uses the real Credential Manager, shared
/// with the integration tests.
#[cfg(all(test, windows))]
#[path = "../tests/support/credential_manager_lock.rs"]
mod credential_manager_lock;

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

    const STORE_A: &str = "0123456789abcdef0123456789abcdef";
    const STORE_B: &str = "fedcba9876543210fedcba9876543210";

    #[test]
    fn target_names_carry_the_store_id() {
        let store = CredentialManagerStore::new();
        assert!(store.target(&OwnerId::local(), AccountId(7)).is_err());
        store.bind_store(STORE_A).unwrap();
        assert_eq!(
            store.target(&OwnerId::local(), AccountId(7)).unwrap(),
            format!("WeMailIt/{STORE_A}/local/7")
        );
        // Account 1 is not a prefix of account 10's entry name in a way that
        // matters: entries are looked up by exact name.
        assert_ne!(
            store.target(&OwnerId::local(), AccountId(1)).unwrap(),
            store.target(&OwnerId::local(), AccountId(10)).unwrap()
        );
        // The same account of another database has another name.
        let other = CredentialManagerStore::new();
        other.bind_store(STORE_B).unwrap();
        assert_ne!(
            store.target(&OwnerId::local(), AccountId(1)).unwrap(),
            other.target(&OwnerId::local(), AccountId(1)).unwrap()
        );
    }

    #[test]
    fn a_store_binds_once_to_a_well_formed_id() {
        let store = CredentialManagerStore::with_prefix("WeMailIt-Test-bind");
        for bad in [
            "",
            "0123456789abcdef",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcde/",
            "0123456789abcdef0123456789abcdef0",
        ] {
            assert!(store.bind_store(bad).is_err(), "{bad:?}");
        }
        // Still unbound after the refusals.
        assert!(store.target(&OwnerId::local(), AccountId(1)).is_err());
        store.bind_store(STORE_A).unwrap();
        store.bind_store(STORE_A).unwrap();
        assert!(store.bind_store(STORE_B).is_err());
        assert!(store
            .target(&OwnerId::local(), AccountId(1))
            .unwrap()
            .contains(STORE_A));
    }

    /// An unbound store refuses every operation before it reaches Credential
    /// Manager (so this runs on every platform).
    #[test]
    fn an_unbound_store_refuses_every_operation() {
        use wemailit_core::SecretKind;
        let store = CredentialManagerStore::with_prefix("WeMailIt-Test-unbound");
        let key = SecretKey::new(OwnerId::local(), AccountId(1), SecretKind::ImapPassword);
        for err in [
            store.get(&key).map(drop).unwrap_err(),
            store.set(&key, Secret::from("pw")).unwrap_err(),
            store.delete(&key).unwrap_err(),
            store
                .delete_account(&OwnerId::local(), AccountId(1))
                .unwrap_err(),
        ] {
            assert!(err.to_string().contains("not ready"), "{err}");
        }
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
    /// Every test holds the machine-wide [`credential_manager_lock`] first (taken
    /// before the `Cleanup`, so it is released after it).
    #[cfg(windows)]
    mod credential_manager {
        use super::*;
        use crate::secrets::credential_manager_lock::credential_manager_lock;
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
                        let target = self.store.target(owner, *account).unwrap();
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

        /// A random store id, as `Engine::store_id` makes them.
        fn store_id() -> String {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let n = u128::from(N.fetch_add(1, Ordering::Relaxed));
            format!(
                "{:032x}",
                nanos ^ (n << 96) ^ (u128::from(std::process::id()) << 64)
            )
        }

        /// A store with a fresh test prefix, bound to a fresh store id.
        fn bound_store(prefix: &str) -> CredentialManagerStore {
            let store = CredentialManagerStore::with_prefix(prefix);
            store.bind_store(&store_id()).unwrap();
            store
        }

        fn setup(accounts: &[i64]) -> (CredentialManagerStore, Vec<(OwnerId, AccountId)>) {
            let store = bound_store(&test_prefix());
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
                .read(&store.target(&OwnerId::local(), AccountId(account)).unwrap())
                .unwrap()
                .is_some()
        }

        #[test]
        fn round_trip_for_each_kind_in_one_entry() {
            let _machine = credential_manager_lock();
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
                .read(&store.target(&OwnerId::local(), AccountId(1)).unwrap())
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
            let _machine = credential_manager_lock();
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
            let _machine = credential_manager_lock();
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
            let _machine = credential_manager_lock();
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
            let other = bound_store(&test_prefix());
            assert!(other
                .get(&key(10, SecretKind::ImapPassword))
                .unwrap()
                .is_none());
        }

        #[test]
        fn the_size_boundary_is_enforced_and_errors_hide_the_value() {
            let _machine = credential_manager_lock();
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
            let _machine = credential_manager_lock();
            let (store, accounts) = setup(&[5]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let target = store.target(&OwnerId::local(), AccountId(5)).unwrap();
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

        /// B2: a Credential Manager error while reading the entry is returned,
        /// and the stored entry is left exactly as it was (only an entry that
        /// exists and cannot be decoded is ever replaced).
        #[test]
        fn a_read_error_is_returned_and_nothing_is_written() {
            let _machine = credential_manager_lock();
            let (store, accounts) = setup(&[6]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let imap = key(6, SecretKind::ImapPassword);
            let smtp = key(6, SecretKind::SmtpPassword);
            store.set(&imap, Secret::from("kept")).unwrap();
            store.set(&smtp, Secret::from("kept too")).unwrap();
            let target = store.target(&OwnerId::local(), AccountId(6)).unwrap();
            let before = backend::session().read(&target).unwrap().unwrap();

            backend::FAIL_NEXT_READ.with(|fail| fail.set(true));
            let err = store.set(&imap, Secret::from("new")).unwrap_err();
            assert!(err.to_string().contains("failed"), "{err}");
            let after = backend::session().read(&target).unwrap().unwrap();
            assert_eq!(before.as_slice(), after.as_slice());
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), "kept");
            assert_eq!(store.get(&smtp).unwrap().unwrap().expose(), "kept too");
        }

        /// A false "not found" on the read inside `set` (Credential Manager
        /// has answered it for an entry that exists) does not drop the other
        /// kind of password stored in the same entry: `set` reads once more.
        #[test]
        fn a_false_not_found_inside_set_keeps_the_other_password() {
            let _machine = credential_manager_lock();
            let (store, accounts) = setup(&[8]);
            let _cleanup = Cleanup {
                store: &store,
                accounts,
            };
            let imap = key(8, SecretKind::ImapPassword);
            let smtp = key(8, SecretKind::SmtpPassword);
            store.set(&imap, Secret::from("mailbox")).unwrap();
            backend::MISS_NEXT_READ.with(|miss| miss.set(true));
            store.set(&smtp, Secret::from("sending")).unwrap();
            assert_eq!(store.get(&imap).unwrap().unwrap().expose(), "mailbox");
            assert_eq!(store.get(&smtp).unwrap().unwrap().expose(), "sending");
        }

        /// B1: two mail databases (two data directories) under one Windows
        /// profile and one prefix: the same account id in each has its own
        /// entry, neither sees the other's, and removing the account in one
        /// leaves the other's.
        #[test]
        fn two_databases_never_see_each_others_entries() {
            let _machine = credential_manager_lock();
            let prefix = test_prefix();
            let first = bound_store(&prefix);
            let second = bound_store(&prefix);
            let accounts = vec![(OwnerId::local(), AccountId(1))];
            let _first_cleanup = Cleanup {
                store: &first,
                accounts: accounts.clone(),
            };
            let _second_cleanup = Cleanup {
                store: &second,
                accounts,
            };
            let imap = key(1, SecretKind::ImapPassword);
            assert!(second.get(&imap).unwrap().is_none());
            first.set(&imap, Secret::from("first-db")).unwrap();
            assert!(
                second.get(&imap).unwrap().is_none(),
                "the other database sees nothing"
            );
            second.set(&imap, Secret::from("second-db")).unwrap();
            assert_eq!(first.get(&imap).unwrap().unwrap().expose(), "first-db");
            assert_eq!(second.get(&imap).unwrap().unwrap().expose(), "second-db");

            first
                .delete_account(&OwnerId::local(), AccountId(1))
                .unwrap();
            assert!(first.get(&imap).unwrap().is_none());
            assert_eq!(second.get(&imap).unwrap().unwrap().expose(), "second-db");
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
            let _machine = credential_manager_lock();
            let prefix = test_prefix();
            // Several instances for the same database: the same prefix and id.
            let id = store_id();
            let same_database = || {
                let store = CredentialManagerStore::with_prefix(prefix.clone());
                store.bind_store(&id).unwrap();
                store
            };
            let stores: Vec<CredentialManagerStore> = (0..3).map(|_| same_database()).collect();
            let guard_store = same_database();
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
