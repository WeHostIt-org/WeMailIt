//! The commands the web client calls through `invoke`.
//!
//! Every command must also be listed in `build.rs` (the app manifest) and allowed
//! in `capabilities/default.json`; the webview cannot call anything else. A test
//! below keeps the three lists equal.
//!
//! - `engine_info`, `startup_status`: always available.
//! - The mail commands ([`mail::MAIL_COMMANDS`]): the local owner's mail, see
//!   [`mail`]. Each takes one JSON object of arguments; wrong or unknown fields
//!   are refused, and every error has the server's `{code, message, fields?}`
//!   shape ([`error::CommandError`]). The Filters commands among them
//!   (`mail_filters`, `mail_save_filters`, `mail_apply_filter`) are in
//!   [`filters`]; the Vacation Reply commands (`mail_vacation`,
//!   `mail_save_vacation`) in [`vacation`]; the Contacts commands (`mail_address_books`,
//!   `mail_contacts_*`, `mail_contact`) in [`contacts`], their changes
//!   (`mail_contact_create`, `_update`, `_copy`, `mail_contacts_delete`,
//!   `_deleted`, `_restore`, `_export`) in [`contacts_write`], the list
//!   commands (`mail_list_create`, `_update`, `_copy`, `_undo`,
//!   `mail_contact_lists`) in [`contacts_lists`], finding and merging
//!   duplicates (`mail_contact_duplicates`, `mail_hide_duplicates`,
//!   `mail_merge_preview`, `_contacts`, `_finish`, `_undo`) in
//!   [`contacts_merge`]; the Calendar
//!   commands (`mail_calendars`, `mail_calendar_*`) in [`calendar`], their
//!   changes, Settings â†’ Calendar and reminders (`mail_calendar_event_editor`,
//!   `_create`, `_update`, `_delete`, `_transfer`, `mail_calendar_deleted`,
//!   `_restore`,
//!   `_settings`, `_set_settings`, `_reminders`, `_reminder_state`) in
//!   [`calendar_write`], and meetings (`mail_calendar_event_answer`,
//!   `mail_message_invitation`, `_answer`, `_update`, `_remove`) in
//!   [`calendar_meeting`]; the Scheduling Assistant's busy times
//!   (`mail_calendar_free_busy`) in [`calendar_freebusy`]; drafts saved on
//!   the server (`mail_drafts_folder`, `mail_set_drafts_folder`,
//!   `mail_save_draft`, `mail_open_draft`, `mail_choose_draft_copy`, `mail_save_draft_to_sent`) in
//!   [`drafts`]; pictures in mail (`mail_pictures`, `mail_trust_sender`,
//!   `mail_trusted_senders`, `mail_remove_trusted_sender`) in [`pictures`];
//!   tags on mail and the tag list kept on this computer (`mail_tags`,
//!   `mail_tag_create`, `_change`, `_remove`, `_restore`, `_adopt`,
//!   `mail_tags_common`, `mail_tag_mail`, `mail_folder_tag_rules`,
//!   `mail_tag_conversations`, `mail_tag_places`) in [`tags`]; signatures
//!   and templates kept on this computer (`mail_signatures`,
//!   `mail_signature*`, `mail_templates`, `mail_template*`) in
//!   [`signatures`]; Send Later and Snooze (`mail_schedule*`,
//!   `mail_scheduled*`, `mail_snooze*`) in [`later`].
//! - The account commands ([`accounts::ACCOUNT_COMMANDS`]): add, change the
//!   password of and remove the local owner's accounts, see [`accounts`]. Same
//!   argument and error rules as the mail commands.
//! - The attachment commands ([`attachments::ATTACHMENT_COMMANDS`]):
//!   `mail_save_attachment`, which asks where to save with the native Save
//!   dialog and writes the file from Rust, see [`attachments`]; and the
//!   pictures' `mail_picture_data`, `mail_save_picture` and
//!   `mail_save_pictures` (a folder chosen with the native dialog), see
//!   [`pictures`]; and Save All for attachments (`mail_save_attachments`,
//!   with its progress and Stop), see [`save_all`]. Same argument and error
//!   rules; they take no path or file name.
//! - The window commands ([`window::WINDOW_COMMANDS`]): `window_close_guard`
//!   and `window_close`, so closing the main window asks "Discard Your
//!   Changes?" while a contact has changes not saved; and
//!   `window_request_attention`, which flashes the taskbar button when a
//!   reminder is due while the window is not in front; see [`window`].
//! - The WeMailIt server commands ([`link::LINK_COMMANDS`]): linking to a
//!   WeMailIt server, its state, Sign In Again; see [`link`] and
//!   `crate::server_link`. They answer while the app is locked; every mail,
//!   account and attachment command refuses then (`403 forbidden`,
//!   [`MailHost::check_unlocked`]).

pub mod accounts;
pub mod attachments;
pub mod calendar;
pub mod calendar_export;
pub mod calendar_freebusy;
pub mod calendar_meeting;
pub mod calendar_subscribe;
pub mod calendar_write;
pub mod contacts;
pub mod contacts_lists;
pub mod contacts_merge;
pub mod contacts_write;
pub mod drafts;
pub mod error;
pub mod filters;
pub mod later;
pub mod limits;
pub mod link;
pub mod mail;
pub mod pictures;
pub mod save_all;
pub mod search;
pub mod send;
pub mod sent_copies;
pub mod signatures;
pub mod tags;
pub mod vacation;
pub mod window;
pub mod wire;

#[cfg(test)]
mod contract_tests;

use serde_json::Value;
use tauri::ipc::{InvokeBody, Request};
use tauri::State;
use wemailit_core::EngineInfo;

use crate::engine_host::{EngineState, StartupStatus};
use error::CommandError;
pub use mail::MailHost;

/// The names in [`crate::run`]'s `generate_handler!` and in `build.rs`.
pub const COMMANDS: &[&str] = &[
    "engine_info",
    "startup_status",
    "mail_accounts",
    "mail_folders",
    "mail_conversations",
    "mail_conversation",
    "mail_search",
    "mail_body",
    "mail_load_images",
    "mail_limits",
    "mail_sync_account",
    "mail_set_flags",
    "mail_move",
    "mail_send",
    "mail_sent_copy",
    "mail_sync_settings",
    "mail_set_sync_settings",
    "mail_sync_status",
    "mail_filters",
    "mail_save_filters",
    "mail_apply_filter",
    "mail_vacation",
    "mail_save_vacation",
    "mail_address_books",
    "mail_contacts_sync",
    "mail_contacts_sync_status",
    "mail_contacts_query",
    "mail_contact",
    "mail_contacts_complete",
    "mail_contacts_senders",
    "mail_contacts_forget_recent",
    "mail_contacts_recipients",
    "mail_contact_create",
    "mail_contact_update",
    "mail_contact_copy",
    "mail_contacts_delete",
    "mail_contacts_deleted",
    "mail_contacts_restore",
    "mail_contacts_export",
    "mail_list_create",
    "mail_list_update",
    "mail_list_copy",
    "mail_list_undo",
    "mail_contact_lists",
    "mail_contact_duplicates",
    "mail_hide_duplicates",
    "mail_merge_preview",
    "mail_merge_contacts",
    "mail_merge_finish",
    "mail_merge_undo",
    "mail_calendars",
    "mail_calendar_sync",
    "mail_calendar_sync_status",
    "mail_calendar_set_shown",
    "mail_calendar_events",
    "mail_calendar_event",
    "mail_calendar_search",
    "mail_calendar_event_editor",
    "mail_calendar_event_create",
    "mail_calendar_event_update",
    "mail_calendar_event_delete",
    "mail_calendar_event_transfer",
    "mail_calendar_event_split",
    "mail_calendar_transfers",
    "mail_calendar_transfer_resolve",
    "mail_calendar_deleted",
    "mail_calendar_restore",
    "mail_calendar_settings",
    "mail_calendar_set_settings",
    "mail_calendar_reminders",
    "mail_calendar_reminder_state",
    "mail_calendar_subscribe",
    "mail_calendar_subscription_refresh",
    "mail_calendar_subscription_update",
    "mail_calendar_subscription_remove",
    "mail_calendar_subscription_restore",
    "mail_calendar_subscriptions_removed",
    "mail_calendar_import_read",
    "mail_calendar_import_preview",
    "mail_calendar_import_events",
    "mail_calendar_import_forget",
    "mail_calendar_export",
    "mail_calendar_event_answer",
    "mail_calendar_free_busy",
    "mail_message_invitation",
    "mail_message_invitation_answer",
    "mail_message_invitation_update",
    "mail_message_invitation_remove",
    "mail_message_invitation_add",
    "mail_drafts_folder",
    "mail_set_drafts_folder",
    "mail_save_draft",
    "mail_open_draft",
    "mail_choose_draft_copy",
    "mail_save_draft_to_sent",
    "mail_pictures",
    "mail_trust_sender",
    "mail_trusted_senders",
    "mail_remove_trusted_sender",
    "mail_tags",
    "mail_tag_create",
    "mail_tag_change",
    "mail_tag_remove",
    "mail_tag_restore",
    "mail_tag_adopt",
    "mail_tags_common",
    "mail_tag_mail",
    "mail_folder_tag_rules",
    "mail_tag_conversations",
    "mail_tag_places",
    "mail_search_server",
    "mail_search_server_open",
    "mail_saved_searches",
    "mail_saved_search_create",
    "mail_saved_search_change",
    "mail_saved_search_remove",
    "mail_saved_search_restore",
    "mail_signatures",
    "mail_signature",
    "mail_signature_create",
    "mail_signature_save",
    "mail_signature_remove",
    "mail_signature_restore",
    "mail_signature_defaults",
    "mail_signature_settings",
    "mail_templates",
    "mail_template",
    "mail_template_file",
    "mail_template_create",
    "mail_template_save",
    "mail_template_remove",
    "mail_template_restore",
    "mail_scheduled",
    "mail_schedule_send",
    "mail_scheduled_pause",
    "mail_scheduled_time",
    "mail_scheduled_send_now",
    "mail_scheduled_keep",
    "mail_snoozed",
    "mail_snooze",
    "mail_snooze_time",
    "mail_snooze_wake",
    "mail_snoozed_folder",
    "mail_set_snoozed_folder",
    "account_list",
    "account_detect",
    "account_lookup",
    "account_add",
    "account_add_cancel",
    "account_change_password",
    "account_remove",
    "account_update_servers",
    "account_set_filter_server",
    "mail_save_attachment",
    "mail_picture_data",
    "mail_save_picture",
    "mail_save_pictures",
    "mail_save_attachments",
    "mail_save_attachments_progress",
    "mail_save_attachments_stop",
    "window_close_guard",
    "window_close",
    "window_request_attention",
    "link_state",
    "link_check_address",
    "link_start",
    "link_wait",
    "link_open_browser",
    "link_cancel",
    "link_sign_in_again",
    "link_check_now",
    "link_open_account_page",
];

/// Returns the engine name and version. Works also when the engine did not start.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
pub fn engine_info(state: State<'_, EngineState>) -> EngineInfo {
    state.engine().map_or(
        EngineInfo {
            name: wemailit_core::PRODUCT_NAME,
            version: wemailit_core::VERSION,
        },
        wemailit_core::Engine::info,
    )
}

/// Whether the engine started: `{"status":"ok","dataDir":â€¦}` or
/// `{"status":"error","kind":â€¦,"message":â€¦,"dataDir":â€¦}` (fixed text, no detail,
/// never a secret).
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
pub fn startup_status(state: State<'_, EngineState>) -> StartupStatus {
    state.status()
}

/// The JSON arguments of a mail command: `invoke(name, args)` sends an object;
/// a raw (binary) body is refused.
///
/// The body is cloned: Tauri hands a command only a borrowed `Request` (its
/// `body()` is `&InvokeBody`; no command argument type gives the body by
/// value), so it cannot be taken. Tauri's own copy of the arguments, password
/// fields included, stays in its IPC message until the command returns and is
/// then freed **without being wiped**, as are the webview's copies. What is
/// wiped is the clone's password strings, which move into
/// [`accounts::Password`] when the arguments are parsed.
fn arguments(request: &Request<'_>) -> Result<Value, CommandError> {
    match request.body() {
        InvokeBody::Json(value) => Ok(value.clone()),
        InvokeBody::Raw(_) => Err(CommandError::invalid_body()),
    }
}

/// One Tauri command per mail command, each a thin wrapper over
/// [`mail::dispatch`] (the arguments are read from the request so that unknown
/// fields can be refused).
macro_rules! mail_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` mail command (see [`mail`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, MailHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                mail::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

mail_commands!(
    mail_accounts,
    mail_folders,
    mail_conversations,
    mail_conversation,
    mail_search,
    mail_body,
    mail_load_images,
    mail_limits,
    mail_sync_account,
    mail_set_flags,
    mail_move,
    mail_send,
    mail_sent_copy,
    mail_sync_settings,
    mail_set_sync_settings,
    mail_sync_status,
    mail_filters,
    mail_save_filters,
    mail_apply_filter,
    mail_vacation,
    mail_save_vacation,
    mail_address_books,
    mail_contacts_sync,
    mail_contacts_sync_status,
    mail_contacts_query,
    mail_contact,
    mail_contacts_complete,
    mail_contacts_senders,
    mail_contacts_forget_recent,
    mail_contacts_recipients,
    mail_contact_create,
    mail_contact_update,
    mail_contact_copy,
    mail_contacts_delete,
    mail_contacts_deleted,
    mail_contacts_restore,
    mail_contacts_export,
    mail_list_create,
    mail_list_update,
    mail_list_copy,
    mail_list_undo,
    mail_contact_lists,
    mail_contact_duplicates,
    mail_hide_duplicates,
    mail_merge_preview,
    mail_merge_contacts,
    mail_merge_finish,
    mail_merge_undo,
    mail_calendars,
    mail_calendar_sync,
    mail_calendar_sync_status,
    mail_calendar_set_shown,
    mail_calendar_events,
    mail_calendar_event,
    mail_calendar_search,
    mail_calendar_event_editor,
    mail_calendar_event_create,
    mail_calendar_event_update,
    mail_calendar_event_delete,
    mail_calendar_event_transfer,
    mail_calendar_event_split,
    mail_calendar_transfers,
    mail_calendar_transfer_resolve,
    mail_calendar_deleted,
    mail_calendar_restore,
    mail_calendar_settings,
    mail_calendar_set_settings,
    mail_calendar_reminders,
    mail_calendar_reminder_state,
    mail_calendar_subscribe,
    mail_calendar_subscription_refresh,
    mail_calendar_subscription_update,
    mail_calendar_subscription_remove,
    mail_calendar_subscription_restore,
    mail_calendar_subscriptions_removed,
    mail_calendar_import_read,
    mail_calendar_import_preview,
    mail_calendar_import_events,
    mail_calendar_import_forget,
    mail_calendar_export,
    mail_calendar_event_answer,
    mail_calendar_free_busy,
    mail_message_invitation,
    mail_message_invitation_answer,
    mail_message_invitation_update,
    mail_message_invitation_remove,
    mail_message_invitation_add,
    mail_drafts_folder,
    mail_set_drafts_folder,
    mail_save_draft,
    mail_open_draft,
    mail_choose_draft_copy,
    mail_save_draft_to_sent,
    mail_pictures,
    mail_trust_sender,
    mail_trusted_senders,
    mail_remove_trusted_sender,
    mail_tags,
    mail_tag_create,
    mail_tag_change,
    mail_tag_remove,
    mail_tag_restore,
    mail_tag_adopt,
    mail_tags_common,
    mail_tag_mail,
    mail_folder_tag_rules,
    mail_tag_conversations,
    mail_tag_places,
    mail_search_server,
    mail_search_server_open,
    mail_saved_searches,
    mail_saved_search_create,
    mail_saved_search_change,
    mail_saved_search_remove,
    mail_saved_search_restore,
    mail_signatures,
    mail_signature,
    mail_signature_create,
    mail_signature_save,
    mail_signature_remove,
    mail_signature_restore,
    mail_signature_defaults,
    mail_signature_settings,
    mail_templates,
    mail_template,
    mail_template_file,
    mail_template_create,
    mail_template_save,
    mail_template_remove,
    mail_template_restore,
    mail_scheduled,
    mail_schedule_send,
    mail_scheduled_pause,
    mail_scheduled_time,
    mail_scheduled_send_now,
    mail_scheduled_keep,
    mail_snoozed,
    mail_snooze,
    mail_snooze_time,
    mail_snooze_wake,
    mail_snoozed_folder,
    mail_set_snoozed_folder,
);

/// One Tauri command per account command, each a thin wrapper over
/// [`accounts::dispatch`].
macro_rules! account_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` account command (see [`accounts`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, MailHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                accounts::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

account_commands!(
    account_list,
    account_detect,
    account_lookup,
    account_add,
    account_add_cancel,
    account_change_password,
    account_remove,
    account_update_servers,
    account_set_filter_server,
);

/// One Tauri command per attachment command (`mail_save_attachment` and the
/// pictures' file commands), each a thin wrapper over
/// [`attachments::dispatch`].
macro_rules! attachment_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` command (see [`attachments`] and [`pictures`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, MailHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                attachments::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

attachment_commands!(
    mail_save_attachment,
    mail_picture_data,
    mail_save_picture,
    mail_save_pictures,
    mail_save_attachments,
    mail_save_attachments_progress,
    mail_save_attachments_stop,
);

/// One Tauri command per link command, each a thin wrapper over
/// [`link::dispatch`].
macro_rules! link_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` command (see [`link`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, crate::server_link::LinkHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                link::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

link_commands!(
    link_state,
    link_check_address,
    link_start,
    link_wait,
    link_open_browser,
    link_cancel,
    link_sign_in_again,
    link_check_now,
    link_open_account_page,
);

/// The `window_close_guard` command (see [`window`]): while `guarded`,
/// closing the main window is held and the page told through
/// `on_close_requested`.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects these by value.
pub fn window_close_guard(
    window: tauri::Window,
    guard: State<'_, window::CloseGuard>,
    guarded: bool,
    on_close_requested: tauri::ipc::Channel<()>,
) {
    if window.label() == crate::MAIN_WINDOW {
        guard.set(guarded, on_close_requested);
    }
}

/// The `window_close` command (see [`window`]): after Discard Changes, the
/// guard is dropped and the main window closed the usual way.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects these by value.
pub fn window_close(window: tauri::Window, guard: State<'_, window::CloseGuard>) {
    if window.label() != crate::MAIN_WINDOW {
        return;
    }
    guard.clear();
    if window.close().is_err() {
        tracing::warn!(
            code = "window_close_failed",
            "the window could not be closed"
        );
    }
}

/// The `window_request_attention` command (see [`window`]): a reminder is
/// due; the main window's taskbar button flashes when it is not in front.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects the window by value.
pub fn window_request_attention(window: tauri::Window) {
    if window.label() != crate::MAIN_WINDOW {
        return;
    }
    let focused = window.is_focused().unwrap_or(false);
    let Some(kind) = window::attention(focused) else {
        return;
    };
    if window.request_user_attention(Some(kind)).is_err() {
        tracing::debug!(
            code = "window_attention_failed",
            "the taskbar button could not flash"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        accounts::ACCOUNT_COMMANDS, attachments::ATTACHMENT_COMMANDS, link::LINK_COMMANDS,
        mail::MAIL_COMMANDS, window::WINDOW_COMMANDS, COMMANDS,
    };

    #[test]
    fn every_command_is_in_the_manifest_and_allowed_and_nothing_else_is() {
        let build = include_str!("../../build.rs");
        let lib = include_str!("../lib.rs");
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities/default.json")).unwrap();
        let permissions: Vec<&str> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        for command in COMMANDS {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "{command} not in build.rs"
            );
            assert!(
                lib.contains(&format!("commands::{command}")),
                "{command} not registered in lib.rs"
            );
        }
        // The app's own commands only: no core permission set, nothing else.
        let expected: Vec<String> = COMMANDS
            .iter()
            .map(|c| format!("allow-{}", c.replace('_', "-")))
            .collect();
        assert_eq!(permissions, expected);
        // The main window only, and never remote content.
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert!(capability.get("remote").is_none());
        assert!(capability.get("webviews").is_none());
        // Then the mail commands, the account commands, the attachment
        // command and the window commands, in order.
        let mail_end = 2 + MAIL_COMMANDS.len();
        let accounts_end = mail_end + ACCOUNT_COMMANDS.len();
        let attachments_end = accounts_end + ATTACHMENT_COMMANDS.len();
        assert_eq!(&COMMANDS[2..mail_end], MAIL_COMMANDS);
        assert_eq!(&COMMANDS[mail_end..accounts_end], ACCOUNT_COMMANDS);
        assert_eq!(
            &COMMANDS[accounts_end..attachments_end],
            ATTACHMENT_COMMANDS
        );
        let window_end = attachments_end + WINDOW_COMMANDS.len();
        assert_eq!(&COMMANDS[attachments_end..window_end], WINDOW_COMMANDS);
        assert_eq!(&COMMANDS[window_end..], LINK_COMMANDS);
    }

    /// The window may call the app's own commands and nothing else: no
    /// permission of Tauri's core or of a plugin (no file system, dialog, shell
    /// or opener), no remote URL, nothing for the mail frame's scheme or origin.
    #[test]
    fn the_capability_grants_nothing_to_the_mail_frame_or_remote_content() {
        let text = include_str!("../../capabilities/default.json");
        let capability: serde_json::Value = serde_json::from_str(text).unwrap();
        let object = capability.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "$schema",
                "description",
                "identifier",
                "permissions",
                "windows"
            ],
            "no `remote`, `webviews`, `local` or `platforms` override"
        );
        for permission in capability["permissions"].as_array().unwrap() {
            // Plain strings only (no scoped objects), each `allow-<command>`.
            let p = permission.as_str().expect("a plain permission name");
            assert!(p.starts_with("allow-") && !p.contains(':'), "{p}");
            for banned in ["fs", "dialog", "shell", "opener", "http", "core"] {
                assert!(!p.contains(&format!("{banned}:")), "{p}");
            }
        }
        let lower = text.to_ascii_lowercase();
        for banned in [
            crate::mail_frame::SCHEME,
            crate::mail_frame::WINDOWS_HOST,
            "localhost",
            "http:",
            "https:",
            "://",
            "\"urls\"",
        ] {
            assert!(!lower.contains(banned), "the capability mentions {banned}");
        }
        // No other capability file exists to grant anything.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, ["default.json"]);
    }
}
