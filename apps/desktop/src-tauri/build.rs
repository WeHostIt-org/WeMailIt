//! Tauri build script: validates `tauri.conf.json`, embeds icons and Windows resources.
//!
//! The app manifest lists the app's own commands, so Tauri generates an
//! `allow-<command>` permission for each and the webview may call only the ones a
//! capability grants (`capabilities/default.json`). Keep this list equal to
//! `commands::COMMANDS` (a test checks it).

//!
//! It also warns about a release build that would load the development server:
//! without the `custom-protocol` feature (which the Tauri CLI turns on) Tauri
//! builds in development mode even in release. Such an executable refuses to
//! start (`build_guard`), so it cannot be shipped by mistake.

fn main() {
    println!("cargo:rerun-if-changed=windows-app-manifest.xml");
    // One complete Windows manifest instead of two: tauri-build's default has
    // only the Common Controls 6 dependency, and with the GNU toolchain MinGW's
    // `default-manifest.o` (`asInvoker`, `longPathAware`) is linked in too,
    // under the same resource id. `windows-app-manifest.xml` has all of both,
    // so the manifest Windows reads (this one: the test executables, which
    // need its Common Controls 6, start) lacks nothing of MinGW's. The GNU
    // linker may still print a duplicate-resource message, because MinGW's
    // object is still linked; that message is expected.
    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new()
            .app_manifest(include_str!("windows-app-manifest.xml")),
    );
    tauri_build::try_build(
        attributes.app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run the Tauri build script");
    warn_about_development_release();
    link_windows_resource_into_tests();
}

/// The app's own commands, in the order of `commands::COMMANDS`.
const COMMANDS: &[&str] = &[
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

/// A release build in development mode loads `devUrl`; `build_guard` makes
/// it refuse to start, and this says so at build time.
fn warn_about_development_release() {
    println!("cargo:rerun-if-env-changed=PROFILE");
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    if release && tauri_build::is_dev() {
        println!(
            "cargo:warning=This release build has no `custom-protocol` feature: it is in \
             development mode and refuses to start. Build the app with the Tauri CLI (or \
             `--features custom-protocol`)."
        );
    }
}

/// `tauri-build` links its Windows resource (which carries the application
/// manifest, `windows-app-manifest.xml`, selecting Common Controls v6) into the
/// binary only. Test executables link Tauri too, and without that manifest
/// Windows refuses to start them
/// (`STATUS_ENTRYPOINT_NOT_FOUND`: `TaskDialogIndirect` exists only in Common
/// Controls v6). Link the same compiled resource into the test executables.
fn link_windows_resource_into_tests() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(out_dir) = std::env::var_os("OUT_DIR") else {
        return;
    };
    let name = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        "libresource.a"
    } else {
        "resource.lib"
    };
    let resource = std::path::Path::new(&out_dir).join(name);
    if resource.is_file() {
        // Integration tests (`tests/`): by path.
        println!("cargo:rustc-link-arg-tests={}", resource.display());
        // The library's unit tests have no link-argument directive of their own:
        // `src/lib.rs` links `resource` under `cfg(test)`, found here.
        println!(
            "cargo:rustc-link-search=native={}",
            std::path::Path::new(&out_dir).display()
        );
    }
}
