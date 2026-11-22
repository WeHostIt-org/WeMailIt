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
//! - [`build_guard`]: builds that refuse to start as the app.

pub mod build_guard;
pub mod commands;
pub mod engine_host;
pub mod logging;
pub mod paths;
pub mod secrets;
pub mod worker;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{Manager, RunEvent};

// The library's unit-test executable links Tauri, and Windows refuses to start
// it without the application manifest that `tauri-build` links into the app
// binary only. `build.rs` puts the compiled resource on the search path.
#[cfg(all(test, windows))]
#[link(name = "resource", kind = "static", modifiers = "+whole-archive")]
extern "C" {}

use crate::commands::MailHost;
use crate::engine_host::EngineState;

/// How long the app waits, after its window closed, for sends and mail changes
/// that are still running before it exits anyway.
pub const EXIT_GRACE: Duration = Duration::from_secs(120);

/// Builds and runs the Tauri application.
///
/// Returns failure without starting anything when this build must not run as
/// the app ([`build_guard`]).
///
/// # Panics
///
/// Panics if the Tauri runtime fails to start (for example, no webview available).
/// A mail engine that cannot start does not panic: it becomes
/// [`EngineState::Failed`], reported by `startup_status`.
pub fn run() -> ExitCode {
    if let Some(refusal) = build_guard::refusal() {
        eprintln!("{}", refusal.message());
        return ExitCode::FAILURE;
    }
    let app = tauri::Builder::default()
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
            app.manage(MailHost::new(state.engine().cloned()));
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
            commands::startup_status,
            commands::mail_accounts,
            commands::mail_folders,
            commands::mail_conversations,
            commands::mail_conversation,
            commands::mail_search,
            commands::mail_body,
            commands::mail_limits,
            commands::mail_sync_account,
            commands::mail_set_flags,
            commands::mail_move,
            commands::mail_send,
            commands::mail_sent_copy,
            commands::account_list,
            commands::account_detect,
            commands::account_add,
            commands::account_add_cancel,
            commands::account_change_password,
            commands::account_remove,
            commands::account_update_servers,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the WeMailIt desktop app");
    let waiting = Arc::new(AtomicBool::new(false));
    app.run(move |app, event| {
        // Closing the last window asks to exit (`code` is `None`); `app.exit`
        // below asks with a code and is let through. While a send or a mail
        // change runs, the exit waits for it, at most `EXIT_GRACE`.
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = &event
        {
            let Some(host) = app.try_state::<MailHost>() else {
                return;
            };
            let work = host.in_flight().clone();
            if work.count() == 0 {
                return;
            }
            api.prevent_exit();
            if waiting.swap(true, Ordering::AcqRel) {
                return;
            }
            tracing::info!(running = work.count(), "waiting for mail work before exit");
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let idle = work.wait_idle(EXIT_GRACE).await;
                if !idle {
                    tracing::warn!(running = work.count(), "exiting with mail work running");
                }
                app.exit(0);
            });
        }
    });
    ExitCode::SUCCESS
}
