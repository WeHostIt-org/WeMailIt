//! Opening and owning the engine.
//!
//! [`start`] runs in Tauri's `setup`: it prepares the data directory, takes the
//! instance lock, checks Credential Manager and opens the engine on
//! `<data dir>/mail.db`. The result is managed as [`EngineState`]: the running
//! [`EngineHost`], or the [`StartupError`] that stopped it, so the UI can show an
//! error screen instead of the app failing to start (`startup_status`).
//!
//! **One process per data directory.** The engine itself does not stop two
//! processes from opening the same database (SQLite in WAL mode lets them both
//! in, and two syncs would then fight over the same rows). The host holds an
//! exclusive lock on `<data dir>/wemailit.lock` (`std::fs::File::try_lock`, an OS
//! lock released when the process ends, also after a crash) for as long as the
//! engine is open; a second open of the same directory fails with
//! [`StartupErrorKind::AlreadyRunning`]. The single-instance plugin normally stops
//! a second launch earlier (it focuses the first window); the lock also covers
//! two processes with the same data directory override.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use wemailit_core::{
    ConnectPolicy, Engine, EngineLimits, EngineOptions, HtmlWorker, SecretStore, StoreLocation,
    TestHooks,
};

use crate::paths::{DataDirError, DataPaths};
use crate::secrets::CredentialManagerStore;

/// What the app manages: the running engine, or why it is not running.
#[derive(Debug)]
pub enum EngineState {
    /// The engine is open.
    Running(EngineHost),
    /// Start-up failed.
    Failed(StartupError),
}

impl EngineState {
    /// The engine, when running.
    pub fn engine(&self) -> Option<&Engine> {
        match self {
            Self::Running(host) => Some(host.engine()),
            Self::Failed(_) => None,
        }
    }

    /// The small status `startup_status` returns.
    pub fn status(&self) -> StartupStatus {
        match self {
            Self::Running(host) => StartupStatus::Ok {
                data_dir: host.paths.dir().display().to_string(),
            },
            Self::Failed(err) => StartupStatus::Error {
                kind: err.kind,
                message: err.kind.message().to_owned(),
                data_dir: err.data_dir.as_ref().map(|d| d.display().to_string()),
            },
        }
    }
}

/// The open engine and what keeps it valid. Dropping it closes the engine, then
/// releases the instance lock.
#[derive(Debug)]
pub struct EngineHost {
    // Field order: the engine is dropped before the lock is released.
    engine: Engine,
    paths: DataPaths,
    html_worker: HtmlWorker,
    /// The bound Credential Manager store, for a linked app's device token
    /// (`None` with another store: tests).
    device_tokens: Option<Arc<CredentialManagerStore>>,
    _lock: InstanceLock,
}

impl EngineHost {
    /// Sanitises a tiny message once through the HTML helper
    /// (`wemailit_core::html_worker::self_check`), so a helper that cannot start
    /// is reported in the log at start-up rather than at the first message. Not
    /// fatal, as in the server: HTML mail is then shown as text.
    pub async fn check_html_worker(&self) {
        if self.html_worker == HtmlWorker::InProcess {
            return;
        }
        match wemailit_core::html_worker::self_check(&self.html_worker, self.engine.limits()).await
        {
            Ok(()) => tracing::info!(
                limits = wemailit_core::html_worker::worker_memory_limit_kind(
                    crate::worker::HOST_HEAP_LIMIT
                ),
                "HTML mail is sanitised in a helper process with a memory limit and a \
                 wall-clock kill"
            ),
            Err(problem) => tracing::error!(
                %problem,
                "the HTML mail helper process does not work; HTML mail will be shown as text"
            ),
        }
    }

    /// The engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The data directory.
    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }

    /// Where a linked app keeps its device token: the same Credential Manager
    /// store as the account passwords, bound to this mail database.
    pub fn device_tokens(&self) -> Option<Arc<dyn crate::secrets::DeviceTokenStore>> {
        self.device_tokens
            .clone()
            .map(|s| s as Arc<dyn crate::secrets::DeviceTokenStore>)
    }
}

/// An exclusive OS lock on `wemailit.lock`, held while the engine is open.
#[derive(Debug)]
struct InstanceLock {
    // Held, never read: the OS lock lives as long as the open file.
    _file: File,
}

impl InstanceLock {
    fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(LockError::Io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held),
            Err(TryLockError::Error(err)) => Err(LockError::Io(err)),
        }
    }
}

enum LockError {
    Held,
    Io(std::io::Error),
}

/// Why the engine did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupErrorKind {
    /// The data directory could not be chosen or created.
    DataDirectory,
    /// Another WeMailIt process has this data directory open.
    AlreadyRunning,
    /// Credential Manager (the password store) cannot be used.
    CredentialManager,
    /// The mail database could not be opened or upgraded.
    Database,
    /// The HTML mail helper process could not be set up (this executable's
    /// path is unknown).
    HelperProcess,
}

impl StartupErrorKind {
    /// A message that can be shown to the person: fixed text, no detail.
    pub fn message(self) -> &'static str {
        match self {
            Self::DataDirectory => "WeMailIt could not create its data folder.",
            Self::AlreadyRunning => {
                "WeMailIt is already running with this data folder. Close the other window first."
            }
            Self::CredentialManager => {
                "WeMailIt could not use Windows Credential Manager, where it keeps account \
                 passwords."
            }
            Self::Database => "WeMailIt could not open its mail database.",
            Self::HelperProcess => "WeMailIt could not prepare its HTML mail helper.",
        }
    }
}

/// A failed start-up: the kind, the data directory if known, and the detail for
/// the log (never shown in the UI, never a secret).
#[derive(Debug)]
pub struct StartupError {
    kind: StartupErrorKind,
    data_dir: Option<PathBuf>,
    detail: String,
}

impl StartupError {
    fn new(kind: StartupErrorKind, data_dir: Option<&Path>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            data_dir: data_dir.map(Path::to_owned),
            detail: detail.into(),
        }
    }

    /// The kind.
    pub fn kind(&self) -> StartupErrorKind {
        self.kind
    }

    /// The detail, for the log.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl From<DataDirError> for StartupError {
    fn from(err: DataDirError) -> Self {
        Self::new(StartupErrorKind::DataDirectory, err.dir(), err.to_string())
    }
}

/// What `startup_status` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StartupStatus {
    /// The engine is running.
    Ok {
        /// The data folder.
        #[serde(rename = "dataDir")]
        data_dir: String,
    },
    /// Start-up failed.
    Error {
        /// Why.
        kind: StartupErrorKind,
        /// Fixed text that can be shown.
        message: String,
        /// The data folder, if one was chosen.
        #[serde(rename = "dataDir")]
        data_dir: Option<String>,
    },
}

/// The desktop app's limits: the engine defaults (made for a server shared by
/// many people) with more mail-server connections, since one person owns them
/// all.
///
/// The defaults allow 4 connections per owner and 64 in total. On the desktop
/// every account belongs to the one local owner, so 4 is shared by background
/// sync of all accounts, opening message bodies (up to 2 per account), sending
/// and saving the Sent copy; with a few accounts syncing, opening a message
/// would wait or fail as busy. 16 for the owner (and so in total) gives every
/// account of a typical setup room for a sync, a body download and a send at
/// once, while staying well below what one mail server allows one user (Dovecot's
/// default is 10 per user and address, and the engine never opens more than one
/// sync, two body downloads and one Sent copy per account).
pub fn desktop_limits() -> EngineLimits {
    let mut limits = EngineLimits::default();
    limits.max_connections = 16;
    limits.max_connections_per_owner = 16;
    limits
}

/// The password store the engine opens with.
#[derive(Debug, Clone)]
pub enum HostSecrets {
    /// Windows Credential Manager: bound to the database's store id
    /// ([`Engine::store_id`]) right after the engine opened, before anything else
    /// can reach the engine (see [`crate::secrets`]).
    CredentialManager(Arc<CredentialManagerStore>),
    /// Any other store, used as it is (tests).
    Other(Arc<dyn SecretStore>),
}

/// Opens the engine in `paths` with `secrets` and `html_worker`: takes the
/// instance lock, then opens `mail.db` with the desktop connect policy and
/// [`desktop_limits`], then binds a Credential Manager store to the database.
///
/// # Errors
///
/// [`StartupErrorKind::AlreadyRunning`], [`StartupErrorKind::DataDirectory`] (the
/// lock file cannot be created), [`StartupErrorKind::Database`] (also when the
/// database's identifier cannot be read) or [`StartupErrorKind::CredentialManager`]
/// (the store refuses the identifier).
pub fn open(
    paths: DataPaths,
    secrets: HostSecrets,
    html_worker: HtmlWorker,
) -> Result<EngineHost, StartupError> {
    open_with_hooks(paths, secrets, html_worker, TestHooks::default())
}

/// [`open`] with engine test hooks. Without the core's `test-support` feature
/// (every build but tests) [`TestHooks`] is empty and changes nothing.
///
/// # Errors
///
/// As [`open`].
pub fn open_with_hooks(
    paths: DataPaths,
    secrets: HostSecrets,
    html_worker: HtmlWorker,
    test_hooks: TestHooks,
) -> Result<EngineHost, StartupError> {
    let dir = paths.dir().to_owned();
    let lock = InstanceLock::acquire(&paths.lock_file()).map_err(|err| match err {
        LockError::Held => StartupError::new(
            StartupErrorKind::AlreadyRunning,
            Some(&dir),
            "the instance lock is held by another process",
        ),
        LockError::Io(err) => StartupError::new(
            StartupErrorKind::DataDirectory,
            Some(&dir),
            format!("could not open the instance lock: {err}"),
        ),
    })?;
    let (store, to_bind): (Arc<dyn SecretStore>, _) = match secrets {
        HostSecrets::CredentialManager(store) => (store.clone(), Some(store)),
        HostSecrets::Other(store) => (store, None),
    };
    let mut options = EngineOptions::new(StoreLocation::File(paths.database()), store);
    options.policy = ConnectPolicy::desktop();
    options.limits = desktop_limits();
    options.html_worker = html_worker.clone();
    options.test_hooks = test_hooks;
    // Opening reads no secret: the store may still be unbound here.
    let engine = Engine::open(options).map_err(|err| {
        StartupError::new(
            StartupErrorKind::Database,
            Some(&dir),
            format!("could not open the mail database: {err}"),
        )
    })?;
    let device_tokens = to_bind.clone();
    if let Some(store) = to_bind {
        // Bound before the engine is handed to anyone: no operation can reach
        // the store unbound (it would refuse anyway).
        let store_id = engine.store_id().map_err(|err| {
            StartupError::new(
                StartupErrorKind::Database,
                Some(&dir),
                format!("could not read the mail database's identifier: {err}"),
            )
        })?;
        store.bind_store(&store_id).map_err(|err| {
            StartupError::new(
                StartupErrorKind::CredentialManager,
                Some(&dir),
                format!("could not bind the password store to the mail database: {err}"),
            )
        })?;
    }
    Ok(EngineHost {
        engine,
        paths,
        html_worker,
        device_tokens,
        _lock: lock,
    })
}

/// The whole start-up: data directory, logging, Credential Manager check, HTML
/// helper, engine. `default_dir` is Tauri's local app data directory.
pub fn start(default_dir: impl FnOnce() -> Option<PathBuf>) -> EngineState {
    let paths = match crate::paths::resolve(default_dir) {
        Ok(paths) => paths,
        Err(err) => {
            crate::logging::init(None);
            return failed(err.into());
        }
    };
    if !crate::logging::init(Some(&paths.log_file())) {
        eprintln!("WeMailIt: the log file could not be opened; logging to standard error only");
    }
    tracing::info!(
        version = wemailit_core::VERSION,
        data_dir = %paths.dir().display(),
        "WeMailIt desktop starting"
    );
    let secrets = crate::secrets::CredentialManagerStore::new();
    if let Err(err) = secrets.check_available() {
        return failed(StartupError::new(
            StartupErrorKind::CredentialManager,
            Some(paths.dir()),
            err.to_string(),
        ));
    }
    let html_worker = match crate::worker::command() {
        Ok(command) => HtmlWorker::Process(command),
        Err(err) => {
            return failed(StartupError::new(
                StartupErrorKind::HelperProcess,
                Some(paths.dir()),
                format!("could not find this executable for the HTML mail helper: {err}"),
            ))
        }
    };
    match open(
        paths,
        HostSecrets::CredentialManager(Arc::new(secrets)),
        html_worker,
    ) {
        Ok(host) => {
            tracing::info!("mail engine open");
            EngineState::Running(host)
        }
        Err(err) => failed(err),
    }
}

fn failed(err: StartupError) -> EngineState {
    tracing::error!(
        kind = ?err.kind,
        data_dir = ?err.data_dir,
        detail = %err.detail,
        "WeMailIt could not start its mail engine"
    );
    EngineState::Failed(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::test_dir;
    use wemailit_core::MemorySecretStore;

    #[test]
    fn startup_status_maps_running_and_each_error() {
        let err = StartupError::new(
            StartupErrorKind::Database,
            Some(Path::new("/data/wemailit")),
            "store error: disk I/O error at /data/wemailit/mail.db",
        );
        let status = EngineState::Failed(err).status();
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["status"], "error");
        assert_eq!(json["kind"], "database");
        assert_eq!(
            json["dataDir"],
            Path::new("/data/wemailit").display().to_string()
        );
        // The detail stays in the log.
        assert!(!json.to_string().contains("disk I/O"), "{json}");

        for (kind, name) in [
            (StartupErrorKind::DataDirectory, "data_directory"),
            (StartupErrorKind::AlreadyRunning, "already_running"),
            (StartupErrorKind::CredentialManager, "credential_manager"),
            (StartupErrorKind::Database, "database"),
            (StartupErrorKind::HelperProcess, "helper_process"),
        ] {
            let status = EngineState::Failed(StartupError::new(kind, None, "x")).status();
            let json = serde_json::to_value(&status).unwrap();
            assert_eq!(json["kind"], name);
            assert_eq!(json["message"], kind.message());
            assert!(json["dataDir"].is_null());
        }

        let data_err = DataDirError::OverrideNotAbsolute(PathBuf::from("rel"));
        assert_eq!(
            StartupError::from(data_err).kind(),
            StartupErrorKind::DataDirectory
        );
    }

    #[test]
    fn desktop_limits_are_valid_and_only_raise_connections() {
        let limits = desktop_limits();
        let defaults = EngineLimits::default();
        assert_eq!(limits.max_connections_per_owner, 16);
        assert!(limits.max_connections_per_owner <= limits.max_connections);
        let mut same = limits.clone();
        same.max_connections = defaults.max_connections;
        same.max_connections_per_owner = defaults.max_connections_per_owner;
        assert_eq!(same, defaults);
    }

    #[test]
    fn a_second_open_of_the_same_directory_is_refused_until_the_first_closes() {
        let dir = test_dir("instance-lock");
        let paths = crate::paths::prepare(dir.clone()).unwrap();
        let first = open(
            paths.clone(),
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap();
        let err = open(
            paths.clone(),
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap_err();
        assert_eq!(err.kind(), StartupErrorKind::AlreadyRunning);
        assert_eq!(
            EngineState::Failed(err).status(),
            StartupStatus::Error {
                kind: StartupErrorKind::AlreadyRunning,
                message: StartupErrorKind::AlreadyRunning.message().to_owned(),
                data_dir: Some(dir.display().to_string()),
            }
        );
        drop(first);
        let again = open(
            paths,
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap();
        drop(again);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unopenable_database_is_a_database_error() {
        let dir = test_dir("bad-db");
        let paths = crate::paths::prepare(dir.clone()).unwrap();
        // A directory where the database file should be.
        std::fs::create_dir_all(paths.database()).unwrap();
        let err = open(
            paths,
            HostSecrets::Other(Arc::new(MemorySecretStore::new())),
            HtmlWorker::InProcess,
        )
        .unwrap_err();
        assert_eq!(err.kind(), StartupErrorKind::Database);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
