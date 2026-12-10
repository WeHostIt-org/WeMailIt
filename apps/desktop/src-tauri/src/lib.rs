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
//! - [`mail_frame`]: the custom scheme that serves HTML mail to the sandboxed
//!   frame.
//! - [`links`]: where the window may go, and links clicked in mail.
//! - [`build_guard`]: builds that refuse to start as the app.
//! - [`server_link`]: linking to a WeMailIt server (check-in, lock, Sign In
//!   Again); the lock is enforced in the mail commands.

pub mod build_guard;
pub mod commands;
pub mod engine_host;
pub mod links;
pub mod logging;
pub mod mail_frame;
pub mod paths;
pub mod secrets;
pub mod server_link;
pub mod worker;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{Manager, RunEvent, WindowEvent};

// The library's unit-test executable links Tauri, and Windows refuses to start
// it without the application manifest that `tauri-build` links into the app
// binary only. `build.rs` puts the compiled resource on the search path.
#[cfg(all(test, windows))]
#[link(name = "resource", kind = "static", modifiers = "+whole-archive")]
extern "C" {}

use crate::commands::accounts::NativeServerConfirm;
use crate::commands::attachments::NativeSaveDialog;
use crate::commands::pictures::NativeFolderDialog;
use crate::commands::window::CloseGuard;
use crate::commands::MailHost;
use crate::engine_host::EngineState;
use crate::links::LinkDecision;

/// How long the app waits, after its window closed, for sends and mail changes
/// that are still running before it exits anyway.
pub const EXIT_GRACE: Duration = Duration::from_secs(120);

/// How long the exit waits for background sync to stop (it only has to drop
/// the sync it runs, so this is never reached in practice).
pub const BACKGROUND_STOP_WAIT: Duration = Duration::from_secs(10);

/// The label of the app's only window (Tauri's default for a configured one).
pub const MAIN_WINDOW: &str = "main";

/// The origin of the main window's page ([`links::app_origin`]): the only one
/// it may load, and the only one that may frame the mail frame's documents.
#[derive(Debug, Clone)]
struct AppOrigin(String);

/// Answers a request on the mail frame's scheme ([`mail_frame::answer`]) from
/// the main window only, on the async runtime.
#[allow(clippy::needless_pass_by_value)] // Tauri's handler signature.
fn serve_mail_frame(
    ctx: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let main = ctx.webview_label() == MAIN_WINDOW;
    tauri::async_runtime::spawn(async move {
        let response = if main {
            let host = app.try_state::<MailHost>().map(|h| h.inner().clone());
            let ancestor = app
                .try_state::<AppOrigin>()
                .map_or_else(String::new, |o| o.0.clone());
            mail_frame::answer(host.as_ref(), &ancestor, request.method(), request.uri()).await
        } else {
            mail_frame::refusal(tauri::http::StatusCode::NOT_FOUND)
        };
        responder.respond(response);
    });
}

/// Opens the main window from its configuration (`tauri.conf.json` has it with
/// `create: false`, so Tauri does not open it itself) with the navigation and
/// new-window handlers of [`links`]: it loads only the app's own origin (any
/// other navigation is refused, never handed to the browser), opens no other
/// window, and hands clicked `http`, `https` and `mailto` links to the default
/// browser or mail program. Also used to bring the window back when the app is
/// launched again while it finishes work after its window closed.
fn open_main_window(app: &tauri::AppHandle) -> tauri::Result<()> {
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN_WINDOW)
        .cloned()
    else {
        tracing::error!(
            code = "no_window_config",
            "the main window is not configured"
        );
        return Ok(());
    };
    let dev_url = if tauri::is_dev() {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    let origin = links::app_origin(dev_url.as_ref(), cfg!(windows), config.use_https_scheme);
    // Kept from the first window on (the same value every time).
    app.manage(AppOrigin(origin.clone()));
    tauri::WebviewWindowBuilder::from_config(app, &config)?
        .on_navigation(move |url| match links::navigation(url, &origin) {
            LinkDecision::Allow => true,
            LinkDecision::OpenOutside | LinkDecision::Refuse => {
                tracing::debug!(code = "navigation_refused", "a navigation was refused");
                false
            }
        })
        .on_new_window(|url, _features| {
            match links::new_window(&url) {
                LinkDecision::OpenOutside => links::open_outside(&url),
                LinkDecision::Allow | LinkDecision::Refuse => {
                    tracing::debug!(code = "new_window_refused", "a new window was refused");
                }
            }
            tauri::webview::NewWindowResponse::Deny
        })
        .build()?;
    Ok(())
}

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
#[allow(clippy::too_many_lines)] // one line per command in the handler list
pub fn run() -> ExitCode {
    if let Some(refusal) = build_guard::refusal() {
        eprintln!("{}", refusal.message());
        return ExitCode::FAILURE;
    }
    let app = tauri::Builder::default()
        // First: a second launch focuses this window and exits, before it opens
        // anything (see engine_host for the lock that backs this up). If the
        // window was closed and the app is still finishing work (see the exit
        // hold below), the window is opened again instead.
        //
        // The plugin calls this synchronously from its window procedure on the
        // main thread, and building a webview window there deadlocks on
        // Windows, so a new window is built on the async runtime after this
        // returns (Tauri hands the creation to the event loop from there).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            } else {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if open_main_window(&handle).is_err() {
                        tracing::error!(
                            code = "window_reopen_failed",
                            "the window could not be opened again"
                        );
                    }
                });
            }
        }))
        // HTML mail for the reading pane's sandboxed frame (see `mail_frame`).
        .register_asynchronous_uri_scheme_protocol(mail_frame::SCHEME, serve_mail_frame)
        .manage(CloseGuard::default())
        .setup(|app| {
            let handle = app.handle().clone();
            let state = engine_host::start(|| handle.path().app_local_data_dir().ok());
            let mail = MailHost::new(state.engine().cloned());
            // The background sync choice (Settings â†’ Mail), read before
            // background sync starts.
            if let EngineState::Running(host) = &state {
                mail.set_settings_file(host.paths().dir().join(commands::mail::SYNC_SETTINGS_FILE));
            }
            mail.set_save_dialog(Arc::new(NativeSaveDialog::new(app.handle().clone())));
            mail.set_folder_dialog(Arc::new(NativeFolderDialog::new(app.handle().clone())));
            mail.set_server_confirm(Arc::new(NativeServerConfirm::new(app.handle().clone())));
            // The link to a WeMailIt server: read before anything can call a
            // mail command, so a locked app is locked from the first call.
            let (tokens, link_file) = match &state {
                EngineState::Running(host) => (
                    host.device_tokens(),
                    Some(host.paths().dir().join(server_link::saved::LINK_FILE)),
                ),
                EngineState::Failed(_) => (None, None),
            };
            let link = server_link::LinkHost::open(server_link::LinkConfig::app(
                mail.clone(),
                tokens,
                link_file,
                Arc::new(server_link::NativeLinkConfirm::new(app.handle().clone())),
                Arc::new(server_link::WindowEvents::new(app.handle().clone())),
            ));
            tauri::async_runtime::spawn(link.clone().run());
            app.manage(link);
            // Stopped before the app exits (see the exit hold below).
            mail.start_background_sync(
                commands::mail::background_sync_config(),
                tauri::async_runtime::handle().inner(),
            );
            // Send Later and Snooze while the app runs (D9, D10).
            commands::later::spawn_scheduler(mail.clone(), tauri::async_runtime::handle().inner());
            app.manage(mail);
            app.manage(state);
            open_main_window(app.handle())?;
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
            commands::mail_load_images,
            commands::mail_limits,
            commands::mail_sync_account,
            commands::mail_set_flags,
            commands::mail_move,
            commands::mail_send,
            commands::mail_sent_copy,
            commands::mail_sync_settings,
            commands::mail_set_sync_settings,
            commands::mail_sync_status,
            commands::mail_filters,
            commands::mail_save_filters,
            commands::mail_apply_filter,
            commands::mail_vacation,
            commands::mail_save_vacation,
            commands::mail_address_books,
            commands::mail_contacts_sync,
            commands::mail_contacts_sync_status,
            commands::mail_contacts_query,
            commands::mail_contact,
            commands::mail_contacts_complete,
            commands::mail_contacts_senders,
            commands::mail_contacts_forget_recent,
            commands::mail_contacts_recipients,
            commands::mail_contact_create,
            commands::mail_contact_update,
            commands::mail_contact_copy,
            commands::mail_contacts_delete,
            commands::mail_contacts_deleted,
            commands::mail_contacts_restore,
            commands::mail_contacts_export,
            commands::mail_list_create,
            commands::mail_list_update,
            commands::mail_list_copy,
            commands::mail_list_undo,
            commands::mail_contact_lists,
            commands::mail_contact_duplicates,
            commands::mail_hide_duplicates,
            commands::mail_merge_preview,
            commands::mail_merge_contacts,
            commands::mail_merge_finish,
            commands::mail_merge_undo,
            commands::mail_calendars,
            commands::mail_calendar_sync,
            commands::mail_calendar_sync_status,
            commands::mail_calendar_set_shown,
            commands::mail_calendar_events,
            commands::mail_calendar_event,
            commands::mail_calendar_search,
            commands::mail_calendar_event_editor,
            commands::mail_calendar_event_create,
            commands::mail_calendar_event_update,
            commands::mail_calendar_event_delete,
            commands::mail_calendar_event_transfer,
            commands::mail_calendar_event_split,
            commands::mail_calendar_transfers,
            commands::mail_calendar_transfer_resolve,
            commands::mail_calendar_deleted,
            commands::mail_calendar_restore,
            commands::mail_calendar_settings,
            commands::mail_calendar_set_settings,
            commands::mail_calendar_reminders,
            commands::mail_calendar_reminder_state,
            commands::mail_calendar_subscribe,
            commands::mail_calendar_subscription_refresh,
            commands::mail_calendar_subscription_update,
            commands::mail_calendar_subscription_remove,
            commands::mail_calendar_subscription_restore,
            commands::mail_calendar_subscriptions_removed,
            commands::mail_calendar_import_read,
            commands::mail_calendar_import_preview,
            commands::mail_calendar_import_events,
            commands::mail_calendar_import_forget,
            commands::mail_calendar_export,
            commands::mail_calendar_event_answer,
            commands::mail_calendar_free_busy,
            commands::mail_message_invitation,
            commands::mail_message_invitation_answer,
            commands::mail_message_invitation_update,
            commands::mail_message_invitation_remove,
            commands::mail_message_invitation_add,
            commands::mail_drafts_folder,
            commands::mail_set_drafts_folder,
            commands::mail_save_draft,
            commands::mail_open_draft,
            commands::mail_choose_draft_copy,
            commands::mail_save_draft_to_sent,
            commands::mail_pictures,
            commands::mail_trust_sender,
            commands::mail_trusted_senders,
            commands::mail_remove_trusted_sender,
            commands::mail_tags,
            commands::mail_tag_create,
            commands::mail_tag_change,
            commands::mail_tag_remove,
            commands::mail_tag_restore,
            commands::mail_tag_adopt,
            commands::mail_tags_common,
            commands::mail_tag_mail,
            commands::mail_folder_tag_rules,
            commands::mail_tag_conversations,
            commands::mail_tag_places,
            commands::mail_search_server,
            commands::mail_search_server_open,
            commands::mail_saved_searches,
            commands::mail_saved_search_create,
            commands::mail_saved_search_change,
            commands::mail_saved_search_remove,
            commands::mail_saved_search_restore,
            commands::mail_signatures,
            commands::mail_signature,
            commands::mail_signature_create,
            commands::mail_signature_save,
            commands::mail_signature_remove,
            commands::mail_signature_restore,
            commands::mail_signature_defaults,
            commands::mail_signature_settings,
            commands::mail_templates,
            commands::mail_template,
            commands::mail_template_file,
            commands::mail_template_create,
            commands::mail_template_save,
            commands::mail_template_remove,
            commands::mail_template_restore,
            commands::mail_scheduled,
            commands::mail_schedule_send,
            commands::mail_scheduled_pause,
            commands::mail_scheduled_time,
            commands::mail_scheduled_send_now,
            commands::mail_scheduled_keep,
            commands::mail_snoozed,
            commands::mail_snooze,
            commands::mail_snooze_time,
            commands::mail_snooze_wake,
            commands::mail_snoozed_folder,
            commands::mail_set_snoozed_folder,
            commands::account_list,
            commands::account_detect,
            commands::account_lookup,
            commands::account_add,
            commands::account_add_cancel,
            commands::account_change_password,
            commands::account_remove,
            commands::account_update_servers,
            commands::account_set_filter_server,
            commands::mail_save_attachment,
            commands::mail_picture_data,
            commands::mail_save_picture,
            commands::mail_save_pictures,
            commands::mail_save_attachments,
            commands::mail_save_attachments_progress,
            commands::mail_save_attachments_stop,
            commands::window_close_guard,
            commands::window_close,
            commands::window_request_attention,
            commands::link_state,
            commands::link_check_address,
            commands::link_start,
            commands::link_wait,
            commands::link_open_browser,
            commands::link_cancel,
            commands::link_sign_in_again,
            commands::link_check_now,
            commands::link_open_account_page,
        ])
        // Closing the main window while the page has a contact with changes
        // not saved: held, and the page asks "Discard Your Changes?"
        // (`commands::window`). Its Discard Changes closes it again.
        .on_window_event(|window, event| {
            if window.label() != MAIN_WINDOW {
                return;
            }
            let Some(guard) = window.try_state::<CloseGuard>() else {
                return;
            };
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    if guard.close_requested() {
                        api.prevent_close();
                    }
                }
                // A window opened again (see the single-instance plugin) has a
                // new page, which sets its own guard.
                WindowEvent::Destroyed => guard.clear(),
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building the WeMailIt desktop app");
    let waiting = Arc::new(AtomicBool::new(false));
    app.run(move |app, event| {
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = &event
        {
            if hold_exit(app, &waiting) {
                api.prevent_exit();
            }
        }
    });
    ExitCode::SUCCESS
}

/// Closing the last window asks to exit (`code` is `None`); `app.exit` below
/// asks with a code and is let through. Background sync is stopped first (its
/// running sync ends; what it synced is kept), so no sync outlives the engine.
/// While a send or a mail change runs, the exit waits for it, at most
/// `EXIT_GRACE`. Returns whether the exit is held for that.
fn hold_exit(app: &tauri::AppHandle, waiting: &Arc<AtomicBool>) -> bool {
    let Some(host) = app.try_state::<MailHost>() else {
        return false;
    };
    let host = host.inner().clone();
    if !host.needs_wind_down() {
        return false;
    }
    if waiting.swap(true, Ordering::AcqRel) {
        return true;
    }
    let app = app.clone();
    let waiting = waiting.clone();
    tauri::async_runtime::spawn(async move {
        let idle = host.wind_down(BACKGROUND_STOP_WAIT, EXIT_GRACE).await;
        // A second launch meanwhile opened the window again: the app goes on
        // (with background sync again), and closing that window asks to exit
        // once more.
        if app.get_webview_window(MAIN_WINDOW).is_some() {
            host.start_background_sync(
                commands::mail::background_sync_config(),
                tauri::async_runtime::handle().inner(),
            );
            waiting.store(false, Ordering::Release);
            return;
        }
        if !idle {
            tracing::warn!(
                running = host.in_flight().count(),
                "exiting with mail work running"
            );
        }
        app.exit(0);
    });
    true
}
