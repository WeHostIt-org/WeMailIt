//! WeMailIt desktop shell.
//!
//! Hosts the web client (`web/`) in a Tauri webview and embeds `wemailit-core`
//! directly, so the desktop app does not need the HTTP server. The web client calls
//! the commands in [`commands`] through `invoke` when it detects it is running
//! inside Tauri.
//!
//! - [`paths`]: where the data lives (`WEMAILIT_DESKTOP_DATA_DIR` overrides it).
//! - [`engine_host`]: opening and owning the engine; the start-up status.
//! - [`secrets`]: account passwords in Windows Credential Manager.
//! - [`logging`]: the size-capped log file.
//! - [`worker`]: the hidden `html-worker` mode of the executable.
//! - [`commands`]: what the webview may call.

pub mod commands;
pub mod engine_host;
pub mod logging;
pub mod paths;
pub mod secrets;
pub mod worker;

use tauri::Manager;

// The library's unit-test executable links Tauri, and Windows refuses to start
// it without the application manifest that `tauri-build` links into the app
// binary only. `build.rs` puts the compiled resource on the search path.
#[cfg(all(test, windows))]
#[link(name = "resource", kind = "static", modifiers = "+whole-archive")]
extern "C" {}

use crate::engine_host::EngineState;

/// Builds and runs the Tauri application.
///
/// # Panics
///
/// Panics if the Tauri runtime fails to start (for example, no webview available).
/// A mail engine that cannot start does not panic: it becomes
/// [`EngineState::Failed`], reported by `startup_status`.
pub fn run() {
    tauri::Builder::default()
        // First: a second launch focuses this window and exits, before it opens
        // anything (see engine_host for the lock that backs this up).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let handle = app.handle().clone();
            let state = engine_host::start(|| handle.path().app_local_data_dir().ok());
            app.manage(state);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if let EngineState::Running(host) = handle.state::<EngineState>().inner() {
                    host.check_html_worker().await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::engine_info,
            commands::startup_status
        ])
        .run(tauri::generate_context!())
        .expect("error while running the WeMailIt desktop app");
}
