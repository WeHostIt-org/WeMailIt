//! Start-up of the desktop engine on a temporary data directory, and the
//! desktop executable as its own HTML mail helper process.
//!
//! The data directory is under `WEMAILIT_DESKTOP_TEST_DIR` (or the system temp
//! dir), never the real profile. The Credential Manager store uses a test-only
//! prefix; these tests add no account, so they write no entry (the availability
//! check only looks one up).

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use wemailit_core::{HtmlWorker, WorkerCommand};
use wemailit_desktop_lib::engine_host::{self, HostSecrets, StartupErrorKind};
#[cfg(windows)]
use wemailit_desktop_lib::engine_host::{EngineState, StartupStatus};
use wemailit_desktop_lib::paths;
#[cfg(windows)]
use wemailit_desktop_lib::secrets::CredentialManagerStore;

fn test_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    base.join(format!("{name}-{}-{nanos}", std::process::id()))
}

#[cfg(windows)]
#[path = "support/credential_manager_lock.rs"]
mod credential_manager_lock;

#[cfg(windows)]
fn test_store() -> CredentialManagerStore {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    CredentialManagerStore::with_prefix(format!("WeMailIt-Test-{}-{nanos}", std::process::id()))
}

#[cfg(windows)]
#[tokio::test]
async fn the_engine_opens_on_a_data_directory_with_credential_manager_and_closes_cleanly() {
    // Its reads too: a read overlapping another process's write can lose it.
    let _machine = credential_manager_lock::credential_manager_lock();
    let dir = test_dir("engine-start");
    let data = paths::prepare(dir.clone()).unwrap();
    let store = test_store();
    store.check_available().unwrap();
    let store = Arc::new(store);
    let host = engine_host::open(
        data.clone(),
        HostSecrets::CredentialManager(store.clone()),
        HtmlWorker::InProcess,
    )
    .unwrap();
    // The store was bound to this database: its entries carry the store id.
    let store_id = host.engine().store_id().unwrap();
    assert!(store
        .target(
            &wemailit_core::OwnerId::local(),
            wemailit_core::AccountId(1)
        )
        .unwrap()
        .contains(&format!("/{store_id}/local/1")));
    assert!(data.database().is_file());
    let state = EngineState::Running(host);
    assert_eq!(
        state.status(),
        StartupStatus::Ok {
            data_dir: dir.display().to_string()
        }
    );
    let engine = state.engine().unwrap().clone();
    assert_eq!(engine.info().name, "WeMailIt");
    let accounts = engine
        .for_owner(wemailit_core::OwnerId::local())
        .accounts()
        .await
        .unwrap();
    assert_eq!(accounts.len(), 0);
    drop(engine);
    // Shutting down: dropping the host closes the engine and releases the lock,
    // so the same directory opens again.
    drop(state);
    let again = engine_host::open(
        data,
        HostSecrets::CredentialManager(Arc::new(test_store())),
        HtmlWorker::InProcess,
    )
    .unwrap();
    // Reopened, the database keeps its identifier.
    assert_eq!(again.engine().store_id().unwrap(), store_id);
    drop(again);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_second_engine_on_the_same_directory_is_refused() {
    let dir = test_dir("engine-twice");
    let data = paths::prepare(dir.clone()).unwrap();
    let first = engine_host::open(
        data.clone(),
        HostSecrets::Other(Arc::new(wemailit_core::MemorySecretStore::new())),
        HtmlWorker::InProcess,
    )
    .unwrap();
    let err = engine_host::open(
        data,
        HostSecrets::Other(Arc::new(wemailit_core::MemorySecretStore::new())),
        HtmlWorker::InProcess,
    )
    .unwrap_err();
    assert_eq!(err.kind(), StartupErrorKind::AlreadyRunning);
    drop(first);
    std::fs::remove_dir_all(dir).unwrap();
}

fn desktop_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wemailit-desktop"))
}

/// The slowest of three starts of the desktop executable as an HTML helper that
/// exits at once (refusing an extra argument).
fn worker_start_up() -> std::time::Duration {
    (0..3)
        .map(|_| {
            let started = std::time::Instant::now();
            let _ = Command::new(desktop_exe())
                .args(["html-worker", "extra"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            started.elapsed()
        })
        .max()
        .unwrap_or_default()
}

/// The desktop executable started as the engine starts it: the start-up self
/// check sanitises a message through it. The display budget is the desktop's
/// plus four times the measured start-up: on a machine busy with the whole
/// workspace's tests a debug build can take more than a second to start, and
/// what this checks is that the executable works as a helper, not how fast it
/// starts.
#[tokio::test]
async fn the_desktop_executable_is_a_working_html_worker() {
    let worker = HtmlWorker::Process(WorkerCommand::new(desktop_exe(), ["html-worker"]));
    let mut limits = engine_host::desktop_limits();
    limits.html_time_budget += worker_start_up() * 4;
    wemailit_core::html_worker::self_check(&worker, &limits)
        .await
        .unwrap();
}

#[test]
fn the_worker_refuses_extra_arguments() {
    let status = Command::new(desktop_exe())
        .args(["html-worker", "extra"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(i32::from(wemailit_core::html_worker::EXIT_BAD_REQUEST))
    );
}
