//! The engine handle that front-ends (desktop shell, HTTP server) hold on to.
//!
//! All mail operations are `async` and return plain, serialisable data from
//! [`crate::model`], so the HTTP API and Tauri commands can expose them directly.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::config::AccountConfig;
use crate::error::{Error, Result};
use crate::imap::session::{Connector, Session};
use crate::mime::parse_message;
use crate::model::{
    Account, AccountId, AccountSyncReport, Conversation, ConversationId, ConversationPage, Folder,
    FolderId, FolderSyncReport, MessageBody, MessageId, MessageSummary, Paging,
};
use crate::secret::{MemorySecretStore, Secret, SecretKey, SecretStore};
use crate::store::Store;
use crate::sync::sync_folder;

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

/// Options for [`Engine::open`].
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// Location of the local mail store.
    pub store: StoreLocation,
    /// Where account passwords are kept. Never the mail store.
    pub secrets: Arc<dyn SecretStore>,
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
        tokio::task::spawn_blocking(move || {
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
        .map_err(|e| Error::Internal(format!("store task failed: {e}")))?
    }
}

fn open_store(location: &StoreLocation) -> Result<Store> {
    match location {
        StoreLocation::File(path) => Store::open(path),
        StoreLocation::InMemory => Store::open_in_memory(),
    }
}

#[derive(Debug)]
struct Inner {
    db: Db,
    secrets: Arc<dyn SecretStore>,
    connector: Connector,
    /// One sync at a time per account.
    account_locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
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
    /// secret store. Nothing survives the process. Use [`Engine::open`] for a
    /// persistent store.
    pub fn new() -> Self {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            Connector::default(),
        )
    }

    /// Opens an engine with the given store and secret store. The store is opened
    /// and migrated immediately.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Store`] if the database cannot be opened or migrated.
    pub fn open(options: EngineOptions) -> Result<Self> {
        let db = Db::new(options.store);
        db.open_now()?;
        Ok(Self::build(db, options.secrets, Connector::default()))
    }

    fn build(db: Db, secrets: Arc<dyn SecretStore>, connector: Connector) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                secrets,
                connector,
                account_locks: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// An ephemeral engine with a custom connector (tests only).
    #[cfg(test)]
    pub(crate) fn with_connector(connector: Connector) -> Self {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            connector,
        )
    }

    #[cfg(test)]
    pub(crate) fn db_for_tests(&self) -> &Db {
        &self.inner.db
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

    fn db(&self) -> &Db {
        &self.inner.db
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
    /// unencrypted transport, connection, TLS and authentication errors.
    pub async fn add_account(&self, config: AccountConfig, password: Secret) -> Result<Account> {
        config.validate()?;
        self.inner.connector.check_transport(&config.imap)?;
        if password.is_empty() {
            return Err(Error::invalid_config("password", "must not be empty"));
        }
        let mut session = self.inner.connector.connect(&config.imap).await?;
        session.login(config.login_name(), &password).await?;
        let folders = session.list().await?;
        session.logout().await;

        let stored = config.clone();
        let id = self
            .db()
            .call(move |s| {
                let id = s.insert_account(&stored)?;
                s.replace_folders(id, &folders)?;
                Ok(id)
            })
            .await?;
        if let Err(err) = self
            .inner
            .secrets
            .set(&SecretKey::imap_password(id), password)
        {
            // Do not leave an account without credentials behind.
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
        self.account(account).await?;
        self.inner
            .secrets
            .set(&SecretKey::imap_password(account), password)
    }

    /// Removes an account, its locally stored mail and its password. Nothing is
    /// deleted on the server.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown account, store and secret store errors.
    pub async fn remove_account(&self, account: AccountId) -> Result<()> {
        let existed = self.db().call(move |s| s.delete_account(account)).await?;
        if !existed {
            return Err(Error::NotFound {
                what: "account",
                id: account.0,
            });
        }
        self.inner
            .secrets
            .delete(&SecretKey::imap_password(account))
    }

    async fn account(&self, id: AccountId) -> Result<Account> {
        self.db()
            .call(move |s| s.account(id))
            .await?
            .ok_or(Error::NotFound {
                what: "account",
                id: id.0,
            })
    }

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

    fn account_lock(&self, account: AccountId) -> Result<Arc<tokio::sync::Mutex<()>>> {
        let mut locks = self
            .inner
            .account_locks
            .lock()
            .map_err(|_| Error::Internal("account lock map poisoned".into()))?;
        Ok(locks.entry(account).or_default().clone())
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
    /// [`AccountSyncReport::failed`].
    ///
    /// # Errors
    ///
    /// Connection, authentication and `LIST` errors, and store errors.
    pub async fn sync_account(&self, account_id: AccountId) -> Result<AccountSyncReport> {
        let account = self.account(account_id).await?;
        let lock = self.account_lock(account_id)?;
        let _guard = lock.lock().await;

        let mut session = self.login(&account).await?;
        session.enable_qresync().await?;
        let remote = session.list().await?;
        let removed_folders = self
            .db()
            .call(move |s| s.replace_folders(account_id, &remote))
            .await?;
        let folders = self.db().call(move |s| s.folders(account_id)).await?;

        let mut report = AccountSyncReport {
            account_id,
            folders: Vec::new(),
            failed: Vec::new(),
            removed_folders,
        };
        for folder in folders.into_iter().filter(|f| f.selectable) {
            let path = self
                .db()
                .call(move |s| s.folder_path(folder.id))
                .await?
                .ok_or(Error::NotFound {
                    what: "folder",
                    id: folder.id.0,
                })?;
            match sync_folder(&mut session, self.db(), folder.id, &path).await {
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
        session.logout().await;
        Ok(report)
    }

    /// Synchronises one folder.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown folder, connection, authentication,
    /// protocol and store errors.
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
        let account = self.account(info.account_id).await?;
        let lock = self.account_lock(account.id)?;
        let _guard = lock.lock().await;

        let mut session = self.login(&account).await?;
        session.enable_qresync().await?;
        let report = sync_folder(&mut session, self.db(), folder, &path).await?;
        session.logout().await;
        Ok(report)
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
    /// on first use (without setting `\Seen`) and cached in the store.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if the message is unknown or no longer on the server,
    /// connection, protocol, store and MIME errors.
    pub async fn fetch_body(&self, id: MessageId) -> Result<MessageBody> {
        if let Some(raw) = self.db().call(move |s| s.raw_body(id)).await? {
            return Ok(parse_message(id, &raw)?.body);
        }
        let location = self
            .db()
            .call(move |s| s.message_location(id))
            .await?
            .ok_or(Error::NotFound {
                what: "message",
                id: id.0,
            })?;
        let account = self.account(location.account_id).await?;
        let mut session = self.login(&account).await?;
        let selected = session.examine(&location.folder_path).await?;
        if selected.uidvalidity != location.uidvalidity {
            session.logout().await;
            return Err(Error::CommandFailed {
                command: "EXAMINE",
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        let fetched = session
            .uid_fetch(&location.uid.to_string(), "UID BODY.PEEK[]", None)
            .await?;
        session.logout().await;
        let raw = fetched
            .into_iter()
            .find(|f| f.uid == location.uid)
            .and_then(|f| f.full)
            .ok_or(Error::NotFound {
                what: "message",
                id: id.0,
            })?;
        let parsed = parse_message(id, &raw)?;
        let has_attachments = parsed.has_attachments;
        let snippet = parsed.snippet.clone();
        self.db()
            .call(move |s| s.store_body(id, &raw, has_attachments, snippet.as_deref()))
            .await?;
        Ok(parsed.body)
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
        let options = EngineOptions {
            store: StoreLocation::File(path.clone()),
            secrets: Arc::new(MemorySecretStore::new()),
        };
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
}
