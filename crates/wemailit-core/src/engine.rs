//! The engine handle that front-ends (desktop shell, HTTP server) hold on to.
//!
//! All mail operations are `async` and return plain, serialisable data from
//! [`crate::model`], so the HTTP API and Tauri commands can expose them directly.
//!
//! ## Account lifecycle
//!
//! Every operation that uses an account's credentials or writes its data goes
//! through the account's *gate*:
//!
//! - It holds the gate's lifecycle lock **shared**, and re-reads the account from
//!   the store after taking it, so it never acts on a stale snapshot. Syncs and the
//!   Sent-folder save also hold the gate's sync lock (one at a time per account).
//! - [`Engine::remove_account`] first signals removal, which ends every
//!   interruptible operation of the account at its next await point (queued ones
//!   included), then takes the lifecycle lock **exclusively**, deletes the
//!   account's secrets, then its data, and drops the gate.
//! - Ids are never reused (the store uses `AUTOINCREMENT`), so nothing that still
//!   holds an old id can reach a newer account, and a write that lands after a
//!   removal fails on the store's foreign keys.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{oneshot, watch, OwnedMutexGuard, OwnedRwLockReadGuard, RwLock, Semaphore};

use crate::compose::{compose, ComposeEnv, Composed, Draft, DraftLink, Threading};
use crate::config::AccountConfig;
use crate::error::{Error, Result};
use crate::imap::conn::MAX_RESPONSE;
use crate::imap::session::{too_many_folders, Connector, Session};
use crate::mime::parse_message;
use crate::model::{
    Account, AccountId, AccountSyncReport, Conversation, ConversationId, ConversationPage,
    EmailAddress, Folder, FolderId, FolderRole, FolderSyncReport, MessageBody, MessageId,
    MessageSummary, Paging, SendReport, SentCopy,
};
use crate::secret::{MemorySecretStore, Secret, SecretKey, SecretStore};
use crate::smtp::client::SmtpConnector;
use crate::store::{MessageLocation, RemoteFolder, Store, MAX_FOLDERS};
use crate::sync::{sync_folder, SyncBudget};

/// Static information about the running engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineInfo {
    /// Product name, e.g. `WeMailIt`.
    pub name: &'static str,
    /// Engine version (the `wemailit-core` crate version).
    pub version: &'static str,
}

/// Where the local mail store lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreLocation {
    /// A SQLite database file (created if missing).
    File(PathBuf),
    /// A private in-memory database, lost when the engine is dropped.
    InMemory,
}

/// Resource limits of an engine. The defaults suit a server shared by many users;
/// the desktop app may raise them. Start from [`EngineLimits::default`] and change
/// fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EngineLimits {
    /// Largest message [`Engine::fetch_body`] downloads, in bytes (at most
    /// 256 MiB). Default: 64 MiB.
    pub max_body_size: usize,
    /// Body downloads running at once in the whole engine. Default: 16.
    pub max_body_fetches: usize,
    /// Body downloads running at once per account. Default: 2.
    pub max_body_fetches_per_account: usize,
    /// Bytes of downloaded bodies cached per account; the least recently used are
    /// evicted beyond it. Default: 512 MiB.
    pub body_cache_per_account: u64,
    /// Soft time budget of one sync: when it is used up, the sync stops between
    /// fetch batches and folders and reports the rest as partial or deferred; the
    /// next sync continues. Default: 10 minutes.
    pub sync_budget: Duration,
    /// Hard limit for one sync (or Sent-folder save), after which it is aborted;
    /// at least `sync_budget`. Default: 20 minutes.
    pub sync_timeout: Duration,
    /// Largest draft: text, HTML and attachment data together, in bytes.
    /// Default: 25 MiB.
    pub max_draft_size: usize,
    /// Most recipients (To, Cc and Bcc together) per message. Default: 100.
    pub max_recipients: usize,
    /// Most attachments per message. Default: 50.
    pub max_attachments: usize,
    /// Largest single attachment, in bytes. Default: 20 MiB.
    pub max_attachment_size: usize,
}

impl Default for EngineLimits {
    fn default() -> Self {
        Self {
            max_body_size: 64 * 1024 * 1024,
            max_body_fetches: 16,
            max_body_fetches_per_account: 2,
            body_cache_per_account: 512 * 1024 * 1024,
            sync_budget: Duration::from_mins(10),
            sync_timeout: Duration::from_mins(20),
            max_draft_size: 25 * 1024 * 1024,
            max_recipients: 100,
            max_attachments: 50,
            max_attachment_size: 20 * 1024 * 1024,
        }
    }
}

impl EngineLimits {
    /// Most concurrent body downloads that can be configured.
    const MAX_CONCURRENCY: usize = 10_000;

    fn validate(&self) -> Result<()> {
        if self.max_body_size == 0 || self.max_body_size > MAX_RESPONSE {
            return Err(Error::invalid_config(
                "limits.max_body_size",
                format!("must be between 1 and {MAX_RESPONSE} bytes"),
            ));
        }
        for (field, value) in [
            ("limits.max_body_fetches", self.max_body_fetches),
            (
                "limits.max_body_fetches_per_account",
                self.max_body_fetches_per_account,
            ),
        ] {
            if value == 0 || value > Self::MAX_CONCURRENCY {
                return Err(Error::invalid_config(
                    field,
                    format!("must be between 1 and {}", Self::MAX_CONCURRENCY),
                ));
            }
        }
        if self.sync_timeout.is_zero() || self.sync_timeout < self.sync_budget {
            return Err(Error::invalid_config(
                "limits.sync_timeout",
                "must be positive and at least limits.sync_budget",
            ));
        }
        for (field, value) in [
            ("limits.max_draft_size", self.max_draft_size),
            ("limits.max_recipients", self.max_recipients),
        ] {
            if value == 0 {
                return Err(Error::invalid_config(field, "must not be 0"));
            }
        }
        Ok(())
    }
}

/// Options for [`Engine::open`]. Build with [`EngineOptions::new`] and change
/// [`EngineOptions::limits`] if needed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EngineOptions {
    /// Location of the local mail store.
    pub store: StoreLocation,
    /// Where account passwords are kept. Never the mail store.
    pub secrets: Arc<dyn SecretStore>,
    /// Resource limits.
    pub limits: EngineLimits,
}

impl EngineOptions {
    /// Options with the default [`EngineLimits`].
    pub fn new(store: StoreLocation, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            secrets,
            limits: EngineLimits::default(),
        }
    }
}

/// The result of [`Engine::send_message`]: the message **was sent**.
#[derive(Debug)]
pub struct SendOutcome {
    /// What the SMTP server accepted and refused.
    pub report: SendReport,
    /// The copy for the Sent folder, which is saved in the background.
    pub sent_copy: SentCopyHandle,
}

/// The pending outcome of saving a sent message to the Sent folder. The save runs
/// in the background whether or not this handle is awaited or kept; dropping it
/// does not cancel the save.
#[derive(Debug)]
pub struct SentCopyHandle {
    rx: oneshot::Receiver<SentCopy>,
}

impl SentCopyHandle {
    /// Waits for the save to finish. Never an error: a failure is
    /// [`SentCopy::Failed`] (the message was sent all the same; do not resend).
    pub async fn outcome(self) -> SentCopy {
        self.rx.await.unwrap_or_else(|_| SentCopy::Failed {
            reason: "the engine stopped before the Sent copy was saved".into(),
        })
    }
}

/// Runs CPU-heavy or blocking work on Tokio's blocking pool.
pub(crate) async fn blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("background task failed: {e}")))?
}

/// Lazily opened store, shared by all clones of an [`Engine`]. SQLite work runs on
/// Tokio's blocking pool.
#[derive(Clone)]
pub(crate) struct Db {
    location: Arc<StoreLocation>,
    store: Arc<Mutex<Option<Store>>>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db")
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

impl Db {
    fn new(location: StoreLocation) -> Self {
        Self {
            location: Arc::new(location),
            store: Arc::new(Mutex::new(None)),
        }
    }

    fn open_now(&self) -> Result<()> {
        let mut guard = self
            .store
            .lock()
            .map_err(|_| Error::Internal("store lock poisoned".into()))?;
        if guard.is_none() {
            *guard = Some(open_store(&self.location)?);
        }
        Ok(())
    }

    /// Runs `f` with the store on the blocking thread pool.
    pub(crate) async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> Result<T> + Send + 'static,
    {
        let db = self.clone();
        blocking(move || {
            let mut guard = db
                .store
                .lock()
                .map_err(|_| Error::Internal("store lock poisoned".into()))?;
            if guard.is_none() {
                *guard = Some(open_store(&db.location)?);
            }
            match guard.as_mut() {
                Some(store) => f(store),
                None => Err(Error::Internal("store not open".into())),
            }
        })
        .await
    }
}

fn open_store(location: &StoreLocation) -> Result<Store> {
    match location {
        StoreLocation::File(path) => Store::open(path),
        StoreLocation::InMemory => Store::open_in_memory(),
    }
}

/// Per-account coordination (see the module docs).
#[derive(Debug)]
struct Gate {
    /// Shared by operations on the account; exclusive for its removal.
    life: Arc<RwLock<()>>,
    /// One sync (or Sent-folder save) at a time.
    sync: Arc<tokio::sync::Mutex<()>>,
    /// Body downloads of this account.
    bodies: Arc<Semaphore>,
    /// Set when the account is being removed.
    removing: watch::Sender<bool>,
}

#[derive(Debug)]
struct Inner {
    db: Db,
    secrets: Arc<dyn SecretStore>,
    connector: Connector,
    smtp: SmtpConnector,
    limits: EngineLimits,
    /// Gates of accounts with operations in progress; dropped when unused.
    gates: Mutex<HashMap<AccountId, Arc<Gate>>>,
    /// Body downloads of the whole engine.
    body_fetches: Arc<Semaphore>,
}

/// A counted reference to an account's gate. The gate is dropped from the map when
/// its last user is gone, so the map only holds accounts in use.
struct GateRef {
    inner: Arc<Inner>,
    id: AccountId,
    gate: Arc<Gate>,
}

impl Drop for GateRef {
    fn drop(&mut self) {
        if let Ok(mut gates) = self.inner.gates.lock() {
            // Clones are only made under this lock, so 2 (the map and us) is exact.
            if gates
                .get(&self.id)
                .is_some_and(|g| Arc::ptr_eq(g, &self.gate) && Arc::strong_count(g) == 2)
            {
                gates.remove(&self.id);
            }
        }
    }
}

/// How an operation takes part in an account's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Shared with other operations; ends when the account is removed.
    Shared,
    /// Like `Shared`, and exclusive among syncs and Sent-folder saves.
    Sync,
    /// Shared, and never cut short: SMTP submission, where stopping half-way would
    /// leave the outcome unknown. Removal waits for it.
    Uninterruptible,
}

/// An account, read under its gate, and the locks that keep it valid. Field order
/// matters: the locks are released before the gate reference is dropped.
struct AccountAccess {
    account: Account,
    removing: watch::Receiver<bool>,
    _sync: Option<OwnedMutexGuard<()>>,
    _life: OwnedRwLockReadGuard<()>,
    gate: GateRef,
}

impl AccountAccess {
    /// Runs `work`, ending it with [`Error::NotFound`] as soon as the account is
    /// being removed.
    async fn interruptible<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        cancel_on_removal(self.removing.clone(), self.account.id, work).await
    }
}

fn account_not_found(id: AccountId) -> Error {
    Error::NotFound {
        what: "account",
        id: id.0,
    }
}

/// Completes when the account is marked as being removed.
async fn removal(mut removing: watch::Receiver<bool>) {
    loop {
        if *removing.borrow_and_update() {
            return;
        }
        if removing.changed().await.is_err() {
            // The gate is gone; it cannot signal anything any more.
            std::future::pending::<()>().await;
        }
    }
}

async fn cancel_on_removal<T>(
    removing: watch::Receiver<bool>,
    id: AccountId,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        () = removal(removing) => Err(account_not_found(id)),
        result = work => result,
    }
}

/// Refuses a folder list that cannot be complete: without INBOX (an empty or cut
/// off `LIST` that still ended with OK) or with too many folders. Replacing the
/// local list with it would delete local folders, messages and cached bodies.
fn check_folder_list(remote: &[RemoteFolder]) -> Result<()> {
    if remote.len() > MAX_FOLDERS {
        return Err(too_many_folders());
    }
    if !remote.iter().any(|f| f.role == Some(FolderRole::Inbox)) {
        return Err(Error::protocol(
            "the server's folder list has no INBOX; the local folders were kept",
        ));
    }
    Ok(())
}

/// Checks a draft against the per-message limits before anything is contacted.
fn check_draft(draft: &Draft, limits: &EngineLimits) -> Result<()> {
    let recipients = draft.to.len() + draft.cc.len() + draft.bcc.len();
    if recipients > limits.max_recipients {
        return Err(Error::InvalidDraft {
            field: "recipients",
            reason: format!(
                "{recipients} recipients; at most {} are allowed",
                limits.max_recipients
            ),
        });
    }
    if draft.attachments.len() > limits.max_attachments {
        return Err(Error::InvalidDraft {
            field: "attachments",
            reason: format!(
                "{} attachments; at most {} are allowed",
                draft.attachments.len(),
                limits.max_attachments
            ),
        });
    }
    if let Some(a) = draft
        .attachments
        .iter()
        .find(|a| a.data.len() > limits.max_attachment_size)
    {
        return Err(Error::InvalidDraft {
            field: "attachments.data",
            reason: format!(
                "an attachment of {} bytes exceeds the limit of {} bytes",
                a.data.len(),
                limits.max_attachment_size
            ),
        });
    }
    let size = draft
        .attachments
        .iter()
        .fold(draft.text.len() + draft.subject.len(), |n, a| {
            n.saturating_add(a.data.len())
        })
        .saturating_add(draft.html.as_ref().map_or(0, String::len));
    if size > limits.max_draft_size {
        return Err(Error::InvalidDraft {
            field: "draft",
            reason: format!(
                "the message is {size} bytes; at most {} are allowed",
                limits.max_draft_size
            ),
        });
    }
    Ok(())
}

/// Handle to the mail engine. Cheap to clone; clones share state.
#[derive(Debug, Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    /// Creates an **ephemeral** engine: an in-memory mail store and an in-memory
    /// secret store, with the default [`EngineLimits`]. Nothing survives the
    /// process. Use [`Engine::open`] for a persistent store.
    pub fn new() -> Self {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            Connector::default(),
            SmtpConnector::default(),
            EngineLimits::default(),
        )
    }

    /// Opens an engine with the given store, secret store and limits. The store is
    /// opened and migrated immediately.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for invalid limits, [`Error::Store`] if the
    /// database cannot be opened or migrated.
    pub fn open(options: EngineOptions) -> Result<Self> {
        options.limits.validate()?;
        let db = Db::new(options.store);
        db.open_now()?;
        Ok(Self::build(
            db,
            options.secrets,
            Connector::default(),
            SmtpConnector::default(),
            options.limits,
        ))
    }

    fn build(
        db: Db,
        secrets: Arc<dyn SecretStore>,
        connector: Connector,
        smtp: SmtpConnector,
        limits: EngineLimits,
    ) -> Self {
        let body_fetches = Arc::new(Semaphore::new(
            limits
                .max_body_fetches
                .clamp(1, EngineLimits::MAX_CONCURRENCY),
        ));
        Self {
            inner: Arc::new(Inner {
                db,
                secrets,
                connector,
                smtp,
                limits,
                gates: Mutex::new(HashMap::new()),
                body_fetches,
            }),
        }
    }

    /// An ephemeral engine with a custom IMAP connector (tests only).
    #[cfg(test)]
    pub(crate) fn with_connector(connector: Connector) -> Self {
        Self::with_connectors(connector, SmtpConnector::default())
    }

    /// An ephemeral engine with custom IMAP and SMTP connectors (tests only).
    #[cfg(test)]
    pub(crate) fn with_connectors(connector: Connector, smtp: SmtpConnector) -> Self {
        Self::with_limits(connector, smtp, EngineLimits::default())
    }

    /// An ephemeral engine with custom connectors and limits (tests only).
    #[cfg(test)]
    pub(crate) fn with_limits(
        connector: Connector,
        smtp: SmtpConnector,
        limits: EngineLimits,
    ) -> Self {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            connector,
            smtp,
            limits,
        )
    }

    #[cfg(test)]
    pub(crate) fn db_for_tests(&self) -> &Db {
        &self.inner.db
    }

    #[cfg(test)]
    pub(crate) fn secrets_for_tests(&self) -> &Arc<dyn SecretStore> {
        &self.inner.secrets
    }

    /// Number of accounts with a gate (tests check that gates are cleaned up).
    #[cfg(test)]
    pub(crate) fn gate_count_for_tests(&self) -> usize {
        self.inner.gates.lock().map_or(usize::MAX, |g| g.len())
    }

    /// The engine version (the `wemailit-core` crate version).
    pub fn version(&self) -> &'static str {
        crate::VERSION
    }

    /// Name and version of the engine.
    pub fn info(&self) -> EngineInfo {
        EngineInfo {
            name: crate::PRODUCT_NAME,
            version: self.version(),
        }
    }

    /// The engine's resource limits.
    pub fn limits(&self) -> &EngineLimits {
        &self.inner.limits
    }

    fn db(&self) -> &Db {
        &self.inner.db
    }

    // ------------------------------------------------------------ account gates

    fn gate(&self, id: AccountId) -> Result<GateRef> {
        let mut gates = self
            .inner
            .gates
            .lock()
            .map_err(|_| Error::Internal("account gate map poisoned".into()))?;
        let per_account = self
            .inner
            .limits
            .max_body_fetches_per_account
            .clamp(1, EngineLimits::MAX_CONCURRENCY);
        let gate = gates
            .entry(id)
            .or_insert_with(|| {
                Arc::new(Gate {
                    life: Arc::new(RwLock::new(())),
                    sync: Arc::new(tokio::sync::Mutex::new(())),
                    bodies: Arc::new(Semaphore::new(per_account)),
                    removing: watch::Sender::new(false),
                })
            })
            .clone();
        Ok(GateRef {
            inner: self.inner.clone(),
            id,
            gate,
        })
    }

    /// Enters the account's gate and reads the account under it.
    async fn access(&self, id: AccountId, kind: Access) -> Result<AccountAccess> {
        let gate = self.gate(id)?;
        let removing = gate.gate.removing.subscribe();
        let life = gate.gate.life.clone();
        let sync = gate.gate.sync.clone();
        let acquire = async move {
            let life = life.read_owned().await;
            let sync = match kind {
                Access::Sync => Some(sync.lock_owned().await),
                Access::Shared | Access::Uninterruptible => None,
            };
            Ok((life, sync))
        };
        let (life, sync) = match kind {
            Access::Uninterruptible => acquire.await?,
            Access::Shared | Access::Sync => {
                cancel_on_removal(removing.clone(), id, acquire).await?
            }
        };
        // Under the lock: the account may have been removed while this waited.
        let account = self.account(id).await?;
        Ok(AccountAccess {
            account,
            removing,
            _sync: sync,
            _life: life,
            gate,
        })
    }

    /// Bounds a sync (or Sent-folder save) by [`EngineLimits::sync_timeout`], so the
    /// account's sync lock cannot be held indefinitely.
    async fn time_limited<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::time::timeout(self.inner.limits.sync_timeout, work)
            .await
            .map_err(|_| Error::Timeout("synchronising the account (time limit reached)"))?
    }

    // ---------------------------------------------------------------- accounts

    /// Adds an account: validates the settings, logs in to the IMAP server to check
    /// them, stores the account and its folder list, and keeps the password in the
    /// secret store. No mail is downloaded; call [`Engine::sync_account`] next.
    ///
    /// The IMAP login is [`AccountConfig::login_name`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for invalid settings, [`Error::Insecure`] for an
    /// unencrypted transport, connection, TLS and authentication errors, and
    /// [`Error::Protocol`] for a folder list without INBOX.
    pub async fn add_account(&self, config: AccountConfig, password: Secret) -> Result<Account> {
        config.validate()?;
        self.inner.connector.check_transport(&config.imap)?;
        self.inner.smtp.check_transport(&config.smtp)?;
        if password.is_empty() {
            return Err(Error::invalid_config("password", "must not be empty"));
        }
        let mut session = self.inner.connector.connect(&config.imap).await?;
        session.login(config.login_name(), &password).await?;
        let folders = session.list().await?;
        session.logout().await;
        check_folder_list(&folders)?;

        let stored = config.clone();
        let id = self
            .db()
            .call(move |s| {
                let id = s.insert_account(&stored)?;
                s.replace_folders(id, &folders)?;
                Ok(id)
            })
            .await?;
        // Under the gate, so a concurrent removal of the new id cannot leave the
        // password behind.
        let saved = match self.access(id, Access::Uninterruptible).await {
            Ok(_access) => {
                // Never inherit secrets stored under this id before (a secret store
                // can outlive the database).
                self.inner.secrets.delete_account(id).and_then(|()| {
                    self.inner
                        .secrets
                        .set(&SecretKey::imap_password(id), password)
                })
            }
            Err(err) => Err(err),
        };
        if let Err(err) = saved {
            // Do not leave an account without credentials behind.
            let _ = self.inner.secrets.delete_account(id);
            let _ = self.db().call(move |s| s.delete_account(id)).await;
            return Err(err);
        }
        tracing::info!(account = %id, "account added");
        Ok(Account { id, config })
    }

    /// All accounts.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] if the store fails.
    pub async fn accounts(&self) -> Result<Vec<Account>> {
        self.db().call(|s| s.accounts()).await
    }

    /// Replaces the stored password of an account. Does not contact the server.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown account, secret store errors.
    pub async fn set_password(&self, account: AccountId, password: Secret) -> Result<()> {
        let access = self.access(account, Access::Shared).await?;
        access
            .interruptible(async {
                self.inner
                    .secrets
                    .set(&SecretKey::imap_password(account), password)
            })
            .await
    }

    /// Sets a separate SMTP password, or with `None` removes it so the IMAP password
    /// is used for sending too (the usual case, e.g. on Mailcow). Does not contact the
    /// server.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown account, [`Error::InvalidConfig`] for an
    /// empty password, secret store errors.
    pub async fn set_smtp_password(
        &self,
        account: AccountId,
        password: Option<Secret>,
    ) -> Result<()> {
        if password.as_ref().is_some_and(Secret::is_empty) {
            return Err(Error::invalid_config("smtp_password", "must not be empty"));
        }
        let access = self.access(account, Access::Shared).await?;
        let key = SecretKey::smtp_password(account);
        access
            .interruptible(async {
                match password {
                    Some(p) => self.inner.secrets.set(&key, p),
                    None => self.inner.secrets.delete(&key),
                }
            })
            .await
    }

    /// Removes an account, its passwords and its locally stored mail. Nothing is
    /// deleted on the server.
    ///
    /// Operations of the account that are in progress or queued end with
    /// [`Error::NotFound`] (a send that is already talking to the SMTP server is
    /// waited for). The secrets are deleted before the data.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown account, store and secret store errors.
    pub async fn remove_account(&self, account: AccountId) -> Result<()> {
        let gate = self.gate(account)?;
        gate.gate.removing.send_replace(true);
        let result = {
            let _exclusive = gate.gate.life.write().await;
            self.remove_account_locked(account).await
        };
        if result.is_ok() {
            if let Ok(mut gates) = self.inner.gates.lock() {
                if gates
                    .get(&account)
                    .is_some_and(|g| Arc::ptr_eq(g, &gate.gate))
                {
                    gates.remove(&account);
                }
            }
        } else {
            gate.gate.removing.send_replace(false);
        }
        result
    }

    async fn remove_account_locked(&self, id: AccountId) -> Result<()> {
        self.account(id).await?;
        // Secrets first: once they are gone nothing can log in as this account,
        // even if deleting the data fails.
        self.inner.secrets.delete_account(id)?;
        if !self.db().call(move |s| s.delete_account(id)).await? {
            return Err(account_not_found(id));
        }
        tracing::info!(account = %id, "account removed");
        Ok(())
    }

    async fn account(&self, id: AccountId) -> Result<Account> {
        self.db()
            .call(move |s| s.account(id))
            .await?
            .ok_or_else(|| account_not_found(id))
    }

    /// Logs in with the account's stored password. Only called with an account read
    /// under its gate.
    async fn login(&self, account: &Account) -> Result<Session> {
        let password = self
            .inner
            .secrets
            .get(&SecretKey::imap_password(account.id))?
            .ok_or(Error::MissingSecret(account.id.0))?;
        let mut session = self.inner.connector.connect(&account.config.imap).await?;
        session
            .login(account.config.login_name(), &password)
            .await?;
        Ok(session)
    }

    // ----------------------------------------------------------------- folders

    /// Folders of an account as stored locally (refreshed by [`Engine::sync_account`]).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown account, store errors.
    pub async fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        self.account(account).await?;
        self.db().call(move |s| s.folders(account)).await
    }

    // -------------------------------------------------------------------- sync

    /// Refreshes the folder list and synchronises every selectable folder over one
    /// connection. A failing folder does not stop the others; it is reported in
    /// [`AccountSyncReport::failed`]. When the time budget
    /// ([`EngineLimits::sync_budget`]) runs out, the remaining folders are listed in
    /// [`AccountSyncReport::deferred`] and the next sync continues.
    ///
    /// # Errors
    ///
    /// Connection, authentication and `LIST` errors (also a folder list without
    /// INBOX, which leaves the local folders untouched), [`Error::Timeout`] after
    /// [`EngineLimits::sync_timeout`], [`Error::NotFound`] if the account is
    /// removed meanwhile, and store errors.
    pub async fn sync_account(&self, account_id: AccountId) -> Result<AccountSyncReport> {
        let access = self.access(account_id, Access::Sync).await?;
        access
            .interruptible(self.time_limited(self.sync_account_locked(&access.account)))
            .await
    }

    async fn sync_account_locked(&self, account: &Account) -> Result<AccountSyncReport> {
        let account_id = account.id;
        let budget = SyncBudget::new(self.inner.limits.sync_budget);
        let mut session = self.login(account).await?;
        session.enable_qresync().await?;
        let remote = session.list().await?;
        check_folder_list(&remote)?;
        let removed_folders = self
            .db()
            .call(move |s| s.replace_folders(account_id, &remote))
            .await?;
        let folders = self.db().call(move |s| s.folders(account_id)).await?;

        let mut report = AccountSyncReport {
            account_id,
            folders: Vec::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
            removed_folders,
        };
        for (index, folder) in folders.into_iter().filter(|f| f.selectable).enumerate() {
            if index > 0 && budget.exhausted() {
                report.deferred.push(folder.id);
                continue;
            }
            let path = self
                .db()
                .call(move |s| s.folder_path(folder.id))
                .await?
                .ok_or(Error::NotFound {
                    what: "folder",
                    id: folder.id.0,
                })?;
            match sync_folder(&mut session, self.db(), folder.id, &path, budget).await {
                Ok(r) => report.folders.push(r),
                // A broken connection fails all remaining folders; stop early.
                Err(err @ (Error::Io { .. } | Error::Timeout(_) | Error::Tls(_))) => {
                    return Err(err);
                }
                Err(err) => {
                    tracing::warn!(folder = %folder.id, error = %err, "folder sync failed");
                    report.failed.push((folder.id, err.to_string()));
                }
            }
        }
        if !report.deferred.is_empty() {
            tracing::info!(
                account = %account_id,
                deferred = report.deferred.len(),
                "sync time budget used up; remaining folders deferred"
            );
        }
        session.logout().await;
        Ok(report)
    }

    /// Synchronises one folder.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown folder (or an account removed meanwhile),
    /// connection, authentication, protocol and store errors, [`Error::Timeout`]
    /// after [`EngineLimits::sync_timeout`].
    pub async fn sync_folder(&self, folder: FolderId) -> Result<FolderSyncReport> {
        let info = self
            .db()
            .call(move |s| s.folder(folder))
            .await?
            .ok_or(Error::NotFound {
                what: "folder",
                id: folder.0,
            })?;
        if !info.selectable {
            return Err(Error::CommandFailed {
                command: "SELECT",
                reason: "the folder cannot hold messages".into(),
            });
        }
        let path = self
            .db()
            .call(move |s| s.folder_path(folder))
            .await?
            .ok_or(Error::NotFound {
                what: "folder",
                id: folder.0,
            })?;
        let access = self.access(info.account_id, Access::Sync).await?;
        let work = async {
            let mut session = self.login(&access.account).await?;
            session.enable_qresync().await?;
            let budget = SyncBudget::new(self.inner.limits.sync_budget);
            let report = sync_folder(&mut session, self.db(), folder, &path, budget).await?;
            session.logout().await;
            Ok(report)
        };
        access.interruptible(self.time_limited(work)).await
    }

    // ----------------------------------------------------------- conversations

    /// One page of conversations with at least one message in `folder`, newest first.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown folder, store errors.
    pub async fn list_conversations(
        &self,
        folder: FolderId,
        paging: Paging,
    ) -> Result<ConversationPage> {
        self.db()
            .call(move |s| {
                if s.folder(folder)?.is_none() {
                    return Err(Error::NotFound {
                        what: "folder",
                        id: folder.0,
                    });
                }
                s.conversations_in_folder(folder, paging)
            })
            .await
    }

    /// A conversation with all its messages (across folders), oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown conversation, store errors.
    pub async fn conversation(&self, id: ConversationId) -> Result<Conversation> {
        self.db()
            .call(move |s| s.conversation(id))
            .await?
            .ok_or(Error::NotFound {
                what: "conversation",
                id: id.0,
            })
    }

    /// Metadata of one message.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown message, store errors.
    pub async fn message(&self, id: MessageId) -> Result<MessageSummary> {
        self.db()
            .call(move |s| s.message(id))
            .await?
            .ok_or(Error::NotFound {
                what: "message",
                id: id.0,
            })
    }

    /// The decoded body and attachment list of a message. Downloaded from the server
    /// on first use (without setting `\Seen`) and cached in the store, within the
    /// account's cache quota ([`EngineLimits::body_cache_per_account`]).
    ///
    /// Downloads are limited per account and engine-wide
    /// ([`EngineLimits::max_body_fetches_per_account`],
    /// [`EngineLimits::max_body_fetches`]); further calls wait.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if the message is unknown, no longer on the server, or was
    /// removed or replaced locally while it downloaded (also when its account is
    /// removed), [`Error::BodyTooLarge`] above [`EngineLimits::max_body_size`],
    /// connection, protocol, store and MIME errors.
    pub async fn fetch_body(&self, id: MessageId) -> Result<MessageBody> {
        if let Some(raw) = self.db().call(move |s| s.raw_body(id)).await? {
            return Ok(blocking(move || parse_message(id, &raw)).await?.body);
        }
        let location = self
            .db()
            .call(move |s| s.message_location(id))
            .await?
            .ok_or(Error::NotFound {
                what: "message",
                id: id.0,
            })?;
        let limit = self.inner.limits.max_body_size;
        if usize::try_from(location.size).unwrap_or(usize::MAX) > limit {
            return Err(Error::BodyTooLarge {
                size: u64::from(location.size),
                limit: u64::try_from(limit).unwrap_or(u64::MAX),
            });
        }
        let access = self.access(location.account_id, Access::Shared).await?;
        let account_slots = access.gate.gate.bodies.clone();
        let engine_slots = self.inner.body_fetches.clone();
        access
            .interruptible(async {
                let closed = |_| Error::Internal("download limiter closed".into());
                let _account_slot = account_slots.acquire_owned().await.map_err(closed)?;
                let _engine_slot = engine_slots.acquire_owned().await.map_err(closed)?;
                self.download_body(&access.account, id, location).await
            })
            .await
    }

    async fn download_body(
        &self,
        account: &Account,
        id: MessageId,
        location: MessageLocation,
    ) -> Result<MessageBody> {
        let not_found = || Error::NotFound {
            what: "message",
            id: id.0,
        };
        let mut session = self.login(account).await?;
        let selected = session.examine(&location.folder_path).await?;
        if selected.uidvalidity != location.uidvalidity {
            session.logout().await;
            return Err(Error::CommandFailed {
                command: "EXAMINE",
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        let raw = session
            .fetch_full_body(location.uid, self.inner.limits.max_body_size)
            .await?;
        session.logout().await;
        let raw = raw.ok_or_else(not_found)?;
        let (parsed, raw) = blocking(move || {
            let parsed = parse_message(id, &raw)?;
            Ok((parsed, raw))
        })
        .await?;
        let has_attachments = parsed.has_attachments;
        let snippet = parsed.snippet.clone();
        let quota = self.inner.limits.body_cache_per_account;
        let stored = self
            .db()
            .call(move |s| {
                s.store_body(
                    id,
                    &location,
                    &raw,
                    has_attachments,
                    snippet.as_deref(),
                    quota,
                )
            })
            .await?;
        if !stored {
            return Err(not_found());
        }
        Ok(parsed.body)
    }

    // ----------------------------------------------------------------- sending

    /// Composes `draft` and sends it over the account's SMTP submission server.
    ///
    /// Returns as soon as the SMTP server has accepted the message: the
    /// [`SendOutcome::report`] lists accepted and refused recipients. The copy for
    /// the Sent folder (IMAP `APPEND` with `\Seen`, then a sync of that folder) is
    /// saved **afterwards in the background**, because it waits for the account's
    /// sync lock; [`SendOutcome::sent_copy`] resolves to its outcome. A failed Sent
    /// copy is never an error: the message went out and must not be resent.
    ///
    /// The draft is checked against [`EngineLimits`] (size, recipients,
    /// attachments) before anything is contacted. The sender defaults to the
    /// account's display name and address. The SMTP login is
    /// [`AccountConfig::login_name`]; the password is the account's SMTP password if
    /// one was set with [`Engine::set_smtp_password`], else its IMAP password.
    ///
    /// # Errors
    ///
    /// Nothing was sent for: [`Error::NotFound`] (unknown account or linked
    /// message), [`Error::InvalidDraft`], [`Error::Insecure`], connection and TLS
    /// errors, [`Error::AuthenticationFailed`], [`Error::MissingSecret`],
    /// [`Error::MessageTooLarge`], [`Error::Unsupported`],
    /// [`Error::RecipientsRejected`] and [`Error::SmtpRejected`].
    ///
    /// [`Error::SendOutcomeUnknown`]: the connection failed after the whole message
    /// was transmitted; it may have been sent. Do not resend automatically.
    pub async fn send_message(&self, account_id: AccountId, draft: Draft) -> Result<SendOutcome> {
        check_draft(&draft, &self.inner.limits)?;
        let access = self.access(account_id, Access::Uninterruptible).await?;
        let account = &access.account;
        self.inner.smtp.check_transport(&account.config.smtp)?;
        let threading = self.threading_for(account_id, draft.link).await?;
        let identity = EmailAddress {
            name: Some(account.config.display_name.clone()),
            address: account.config.email.clone(),
        };
        let env = ComposeEnv::now()?;
        let composed = blocking(move || compose(&draft, &identity, &threading, &env)).await?;
        let password = match self
            .inner
            .secrets
            .get(&SecretKey::smtp_password(account_id))?
        {
            Some(p) => p,
            None => self
                .inner
                .secrets
                .get(&SecretKey::imap_password(account_id))?
                .ok_or(Error::MissingSecret(account_id.0))?,
        };

        let mut session = self.inner.smtp.connect(&account.config.smtp).await?;
        session
            .authenticate(account.config.login_name(), &password)
            .await?;
        drop(password);
        let delivery = match session.send(&composed).await {
            Ok(d) => d,
            Err(err) => {
                session.quit().await;
                return Err(err);
            }
        };
        session.quit().await;
        drop(access);
        tracing::info!(
            account = %account_id,
            accepted = delivery.accepted.len(),
            rejected = delivery.rejected.len(),
            "message sent"
        );
        let report = SendReport {
            message_id: composed.message_id.clone(),
            accepted: delivery.accepted,
            rejected: delivery.rejected,
        };

        // The Sent copy waits for the sync lock: do it in the background, so the
        // caller learns at once that the message went out.
        let (tx, rx) = oneshot::channel();
        let engine = self.clone();
        tokio::spawn(async move {
            let copy = match engine.save_to_sent(account_id, &composed).await {
                Ok(copy) => copy,
                Err(err) => {
                    tracing::warn!(account = %account_id, error = %err, "saving to Sent failed");
                    SentCopy::Failed {
                        reason: err.to_string(),
                    }
                }
            };
            let _ = tx.send(copy);
        });
        Ok(SendOutcome {
            report,
            sent_copy: SentCopyHandle { rx },
        })
    }

    /// Threading headers for a draft's reply/forward link.
    async fn threading_for(
        &self,
        account: AccountId,
        link: Option<DraftLink>,
    ) -> Result<Threading> {
        let Some(link) = link else {
            return Ok(Threading::default());
        };
        let id = match link {
            DraftLink::Reply(id) | DraftLink::Forward(id) => id,
        };
        let parent = self.message(id).await?;
        if parent.account_id != account {
            return Err(Error::NotFound {
                what: "message",
                id: id.0,
            });
        }
        let own = parent.message_id_header.as_deref();
        Ok(match link {
            DraftLink::Reply(_) => Threading::reply(own, &parent.references),
            DraftLink::Forward(_) => Threading::forward(own),
        })
    }

    /// Appends the sent message to the Sent folder and refreshes that folder, under
    /// the account's sync lock.
    async fn save_to_sent(&self, account_id: AccountId, composed: &Composed) -> Result<SentCopy> {
        let access = self.access(account_id, Access::Sync).await?;
        access
            .interruptible(self.time_limited(self.save_to_sent_locked(&access.account, composed)))
            .await
    }

    async fn save_to_sent_locked(
        &self,
        account: &Account,
        composed: &Composed,
    ) -> Result<SentCopy> {
        let account_id = account.id;
        let mut session = self.login(account).await?;

        let find_sent = move |s: &mut Store| -> Result<Option<Folder>> {
            Ok(s.folders(account_id)?
                .into_iter()
                .find(|f| f.role == Some(FolderRole::Sent) && f.selectable))
        };
        let mut sent = self.db().call(find_sent).await?;
        if sent.is_none() {
            // The folder list may be stale: refresh it once.
            let remote = session.list().await?;
            check_folder_list(&remote)?;
            self.db()
                .call(move |s| s.replace_folders(account_id, &remote))
                .await?;
            sent = self.db().call(find_sent).await?;
        }
        let Some(folder) = sent else {
            session.logout().await;
            return Ok(SentCopy::NoSentFolder);
        };
        let folder_id = folder.id;
        let path = self
            .db()
            .call(move |s| s.folder_path(folder_id))
            .await?
            .ok_or(Error::NotFound {
                what: "folder",
                id: folder_id.0,
            })?;
        session.append(&path, "\\Seen", &composed.sent_copy).await?;

        // The copy is on the server now. Problems updating the local store are
        // logged, not reported as a failed save: the next sync picks it up.
        let message_id = match self
            .refresh_sent(&mut session, folder_id, &path, composed)
            .await
        {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(folder = %folder_id, error = %err, "syncing Sent after append failed");
                None
            }
        };
        session.logout().await;
        Ok(SentCopy::Saved {
            folder_id,
            message_id,
        })
    }

    /// Syncs the Sent folder and caches the sent copy's body locally.
    async fn refresh_sent(
        &self,
        session: &mut Session,
        folder: FolderId,
        path: &str,
        composed: &Composed,
    ) -> Result<Option<MessageId>> {
        session.enable_qresync().await?;
        let budget = SyncBudget::new(self.inner.limits.sync_budget);
        sync_folder(session, self.db(), folder, path, budget).await?;
        let header = composed.message_id.clone();
        let Some(id) = self
            .db()
            .call(move |s| s.message_by_header(folder, &header))
            .await?
        else {
            return Ok(None);
        };
        let Some(location) = self.db().call(move |s| s.message_location(id)).await? else {
            return Ok(None);
        };
        let raw = composed.sent_copy.clone();
        let (parsed, raw) = blocking(move || {
            let parsed = parse_message(id, &raw)?;
            Ok((parsed, raw))
        })
        .await?;
        let has_attachments = parsed.has_attachments;
        let snippet = parsed.snippet;
        let quota = self.inner.limits.body_cache_per_account;
        let stored = self
            .db()
            .call(move |s| {
                s.store_body(
                    id,
                    &location,
                    &raw,
                    has_attachments,
                    snippet.as_deref(),
                    quota,
                )
            })
            .await?;
        Ok(stored.then_some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_crate_version() {
        let engine = Engine::new();
        assert_eq!(engine.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(engine.info().name, "WeMailIt");
    }

    #[tokio::test]
    async fn ephemeral_engine_starts_empty() {
        let engine = Engine::new();
        assert_eq!(
            engine.accounts().await.unwrap(),
            Vec::<crate::model::Account>::new()
        );
        assert!(matches!(
            engine.list_folders(AccountId(1)).await,
            Err(Error::NotFound {
                what: "account",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn rejects_plaintext_transport() {
        let engine = Engine::new();
        let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
        config.imap.security = crate::TransportSecurity::None;
        let err = engine
            .add_account(config, Secret::from("pw"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Insecure(_)), "{err:?}");
    }

    #[tokio::test]
    async fn persistent_store_survives_reopen() {
        let dir = std::env::temp_dir().join(format!("wemailit-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.sqlite3");
        let _ = std::fs::remove_file(&path);
        let options = EngineOptions::new(
            StoreLocation::File(path.clone()),
            Arc::new(MemorySecretStore::new()),
        );
        let engine = Engine::open(options.clone()).unwrap();
        let config = AccountConfig::mailcow("Ada", "ada@example.org", "mail.example.org");
        let stored = config.clone();
        engine
            .db()
            .call(move |s| s.insert_account(&stored))
            .await
            .unwrap();
        drop(engine);
        let engine = Engine::open(options).unwrap();
        let accounts = engine.accounts().await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].config, config);
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_limits_are_refused() {
        let options = |limits: EngineLimits| EngineOptions {
            limits,
            ..EngineOptions::new(StoreLocation::InMemory, Arc::new(MemorySecretStore::new()))
        };
        let limits = EngineLimits {
            max_body_size: MAX_RESPONSE + 1,
            ..EngineLimits::default()
        };
        assert!(matches!(
            Engine::open(options(limits)),
            Err(Error::InvalidConfig {
                field: "limits.max_body_size",
                ..
            })
        ));
        let limits = EngineLimits {
            max_body_fetches_per_account: 0,
            ..EngineLimits::default()
        };
        assert!(Engine::open(options(limits)).is_err());
        let mut limits = EngineLimits::default();
        limits.sync_timeout = limits.sync_budget / 2;
        assert!(Engine::open(options(limits)).is_err());
        assert!(Engine::open(options(EngineLimits::default())).is_ok());
    }

    /// The engine's futures must be `Send`: the server runs them on a
    /// multi-threaded runtime.
    #[test]
    fn engine_futures_are_send() {
        fn assert_send<T: Send>(_: &T) {}
        let engine = Engine::new();
        assert_send(&engine.sync_account(AccountId(1)));
        assert_send(&engine.sync_folder(FolderId(1)));
        assert_send(&engine.fetch_body(MessageId(1)));
        assert_send(&engine.remove_account(AccountId(1)));
        assert_send(&engine.send_message(AccountId(1), Draft::default()));
        assert_send(&engine.set_password(AccountId(1), Secret::from("x")));
    }
}
