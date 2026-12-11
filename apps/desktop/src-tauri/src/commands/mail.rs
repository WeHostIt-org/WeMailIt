//! The mail commands: what the web client's `MailClient` needs, for the local
//! owner only.
//!
//! [`dispatch`] is the single entry point: the Tauri commands in
//! [`super`] and the tests both call it with the command name and the JSON
//! arguments. It parses the arguments (unknown fields, wrong types and
//! oversized arguments are refused before anything else), checks the limits,
//! calls the engine through [`OwnerHandle`] for [`OwnerId::local`], and maps
//! the result to the server's wire shapes ([`super::wire`]) or the error to the
//! server's error shape ([`super::error`]). It logs the command name and the
//! error code of a failure, never arguments or content.
//!
//! **Work that must not be cut off.** Sends (and their Sent copies) and flag
//! changes and moves run in tasks of their own that hold an [`InFlightGuard`]:
//! closing the window or dropping the command's future does not stop them, and
//! the app does not exit while any runs (`RunEvent::ExitRequested` in
//! `lib.rs`, see [`MailHost::in_flight`]). The engine itself already runs a
//! send in its own task and records its outcome under the idempotency key.
//!
//! **Background sync.** [`MailHost::start_background_sync`] runs the engine's
//! shared scheduler ([`wemailit_core::background`]) over the local owner's
//! accounts, every [`BACKGROUND_SYNC_INTERVAL`] each, in the same sync slot as
//! `mail_sync_account` ([`wemailit_core::background::SyncSlots`]: a Sync of the
//! same account pressed meanwhile joins it, a Sync of another account makes it
//! give way) and with [`MailHost::after_sync`] for the recorded status and a
//! refused password (except that a background sync never records Cannot
//! Connect). An account showing "Password Needed" is not synced by itself
//! until its password changes or a Sync you press works. The app starts it in
//! `setup` and stops it before it exits ([`MailHost::wind_down`]); it holds no
//! [`InFlightGuard`]: a sync cut off at exit keeps what it synced.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use wemailit_core::background::{
    gave_way_error, Attempt, BackgroundHost, BackgroundSync, BackgroundSyncConfig, Candidate,
    CandidatesUnavailable, ManualSyncs, PressedSync, SharedResult, SyncChoice, SyncResult,
    SyncSlots,
};
use wemailit_core::watch::{WatchControl, Watched};
use wemailit_core::{
    AccountId, ActionSelection, AuthDetail, ConversationId, DraftLink, Engine,
    ErrorCode as MailCode, FlagChange, FolderId, MessageId, MoveTarget, OwnerHandle, OwnerId,
    Paging, SearchQuery, SecretKind,
};

use super::accounts::{AccountStatus, ServerConfirm};
use super::attachments::SaveDialog;
use super::error::{action_error, mail_error, CommandError, ErrorCode};
use super::limits::{InFlight, InFlightGuard, Policy, Window};
use super::pictures::FolderDialog;
use super::send::{link_not_found, prepare, send_error, Prepared};
use super::sent_copies::{Recorded, Registry};
use super::wire::{
    max_request_bytes, AccountArgs, ActionReportView, ConversationArgs, ConversationPageView,
    ConversationView, ConversationsArgs, DraftLinkKind, FlagsArgs, MailAccountView,
    MailAttachmentView, MailFolderView, MailLimitsView, MessageArgs, MessageBodyView,
    MessageHtmlStatus, MessageHtmlView, MoveArgs, MoveRole, NoArgs, RejectedRecipientView,
    RemoteImagesView, SearchArgs, SearchPageView, SendArgs, SendResultView, SentCopyArgs,
    SentCopyStatus, SentCopyView, SyncProblemCode, SyncProblemView, SyncResultView,
    SyncSettingsArgs, SyncSettingsView, SyncStatusView, DEFAULT_PAGE, DEFAULT_SEARCH_PAGE,
    MAX_PAGE,
};

/// The mail command names, in [`dispatch`] order.
pub const MAIL_COMMANDS: &[&str] = &[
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
];

/// Most ids of each kind in one action (the server's `MAX_ACTION_IDS`); the
/// engine's message cap applies on top.
pub const MAX_ACTION_IDS: usize = 1000;

/// Largest arguments of every command but `mail_send`, `mail_save_draft`, `mail_save_filters`
/// ([`super::filters::MAX_FILTERS_ARGS_BYTES`]) and `mail_apply_filter`
/// ([`super::filters::MAX_APPLY_ARGS_BYTES`]), in bytes of JSON (the
/// server's body limit for its other routes).
pub const MAX_ARGS_BYTES: usize = 64 * 1024;

/// What the mail commands share: the engine (when it runs), the limits and the
/// Sent-copy outcomes. Cheap to clone.
#[derive(Debug, Clone)]
pub struct MailHost {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    engine: Option<Engine>,
    policy: Policy,
    /// Held while a password is saved, and while a refused one is removed after
    /// a sync: the two never interleave ([`MailHost::lock_passwords`]).
    passwords: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    sent_copies: Mutex<Registry>,
    in_flight: InFlight,
    /// The Save dialog of `mail_save_attachment` ([`MailHost::set_save_dialog`]).
    save_dialog: OnceLock<Arc<dyn SaveDialog>>,
    /// The folder choice of `mail_save_pictures` and `mail_save_attachments`
    /// ([`MailHost::set_folder_dialog`]).
    folder_dialog: OnceLock<Arc<dyn FolderDialog>>,
    /// Save All of attachments: the runs and what waits for Try Again.
    save_all: Mutex<super::save_all::SaveAllState>,
    /// The confirmation of a new mail server in Server Settings
    /// ([`MailHost::set_server_confirm`]).
    server_confirm: OnceLock<Arc<dyn ServerConfirm>>,
    /// Background sync while it runs ([`MailHost::start_background_sync`]).
    background: Mutex<Option<BackgroundSync<AccountId>>>,
    /// The one sync slot, for `mail_sync_account` and background syncs.
    sync_slots: SyncSlots<(), Shared>,
    /// How often mail syncs by itself (Settings â†’ Mail), as saved.
    sync_choice: Mutex<SyncChoice>,
    /// Where the choice is saved ([`MailHost::set_settings_file`]); without
    /// one (tests) it is kept in memory only.
    settings_file: OnceLock<PathBuf>,
    /// Held across a whole save of the choice (write, rename, then the choice
    /// in use), so two saves never interleave and the file and the choice in
    /// use always end as the same, the last one.
    saving_choice: tokio::sync::Mutex<()>,
    /// Set while a linked app is locked (`crate::server_link`): every mail,
    /// account and attachment command, the mail frame and background sync
    /// refuse ([`MailHost::check_unlocked`]).
    locked: std::sync::atomic::AtomicBool,
    /// How background sync was started, to start it again after a lock
    /// ([`MailHost::set_locked`]); cleared when it is stopped for good.
    background_resume: Mutex<Option<(BackgroundSyncConfig, tokio::runtime::Handle)>>,
}

#[derive(Debug, Default)]
struct State {
    syncs: Window,
    sends: Window,
    send_recipients: Window,
    searches: Window,
    server_searches: Window,
    actions: Window,
    checks: Window,
    downloads: Window,
    image_loads: Window,
    pictures: Window,
    filters: Window,
    vacation_reads: Window,
    filter_apply: Window,
    contacts: Window,
    contacts_complete: Window,
    contacts_sync: Window,
    contacts_write: Window,
    contacts_recipients: Window,
    contacts_duplicates: Window,
    calendar: Window,
    calendar_sync: Window,
    calendar_write: Window,
    calendar_free_busy: Window,
    drafts: Window,
    drafts_read: Window,
    sending: bool,
    checking: bool,
    searching: usize,
    acting: usize,
    /// Attachments being saved (`mail_save_attachment`).
    downloading: usize,
    /// Stops the account check that is running (`account_add_cancel`).
    cancel_check: Option<tokio::sync::oneshot::Sender<()>>,
    /// Which account check holds `checking`: a stopped check gives its place
    /// back at once, and its slot then frees nothing when it ends.
    check_turn: u64,
    /// Per account, bumped whenever its passwords or servers change (and when it
    /// is removed): a sync that started before answers about the old ones, so
    /// its outcome is not recorded and its refusal removes nothing.
    password_epochs: HashMap<i64, u64>,
}

/// What a background sync shares with a Sync of the same account pressed
/// meanwhile: the engine's result and the password epoch it started at, so
/// the Sync records it as its own ([`MailHost::after_sync`], which counts
/// for nothing if the password changed since).
#[derive(Debug, Clone)]
struct Shared {
    epoch: u64,
    result: SyncResult,
}

impl SharedResult for Shared {
    fn sync_result(&self) -> &SyncResult {
        &self.result
    }
}

/// Which counter a [`Slot`] releases.
#[derive(Debug, Clone, Copy)]
enum SlotKind {
    Send,
    Search,
    Action,
    Check,
    Download,
}

/// One running sync, send, search, action or account check; dropping it frees its place.
#[derive(Debug)]
pub(super) struct Slot {
    inner: Arc<Inner>,
    kind: SlotKind,
    /// For an account check: its turn ([`State::check_turn`]).
    turn: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.inner.lock_state();
        match self.kind {
            SlotKind::Send => state.sending = false,
            SlotKind::Search => state.searching = state.searching.saturating_sub(1),
            SlotKind::Action => state.acting = state.acting.saturating_sub(1),
            SlotKind::Download => state.downloading = state.downloading.saturating_sub(1),
            // Only while it still holds the place: a stopped check gave it
            // back already, maybe to the next one.
            SlotKind::Check if state.check_turn == self.turn => {
                state.checking = false;
                state.cancel_check = None;
            }
            SlotKind::Check => {}
        }
    }
}

impl Inner {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        // Counters only: a panic while holding the lock leaves nothing that
        // matters inconsistent.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_copies(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.sent_copies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl MailHost {
    /// The commands over `engine` (`None` when it did not start: every mail
    /// command then fails with `internal`) with the desktop's limits.
    pub fn new(engine: Option<Engine>) -> Self {
        Self::with_policy(engine, Policy::desktop())
    }

    /// [`Self::new`] with other limits (tests).
    pub fn with_policy(engine: Option<Engine>, policy: Policy) -> Self {
        Self {
            inner: Arc::new(Inner {
                engine,
                policy,
                passwords: tokio::sync::Mutex::new(()),
                state: Mutex::new(State::default()),
                sent_copies: Mutex::new(Registry::default()),
                in_flight: InFlight::default(),
                save_dialog: OnceLock::new(),
                folder_dialog: OnceLock::new(),
                save_all: Mutex::new(super::save_all::SaveAllState::default()),
                server_confirm: OnceLock::new(),
                background: Mutex::new(None),
                sync_slots: SyncSlots::new(),
                sync_choice: Mutex::new(SyncChoice::default()),
                settings_file: OnceLock::new(),
                saving_choice: tokio::sync::Mutex::new(()),
                locked: std::sync::atomic::AtomicBool::new(false),
                background_resume: Mutex::new(None),
            }),
        }
    }

    /// Locks or unlocks the mail (a linked app the server locked, or one
    /// offline too long; see `crate::server_link`). While locked, every mail,
    /// account and attachment command and the mail frame refuse with
    /// [`CommandError::locked`]. Locking also stops background sync (and the
    /// Inbox watch it runs, so nothing goes on with a handle taken before);
    /// unlocking starts it again as it was started. Returns whether the lock
    /// changed.
    pub fn set_locked(&self, locked: bool) -> bool {
        let was = self
            .inner
            .locked
            .swap(locked, std::sync::atomic::Ordering::SeqCst);
        if was == locked {
            return false;
        }
        if locked {
            // Save All forgets what waits for Try Again (folder paths and
            // attachment names) and every run stops before its next file.
            self.save_all_state().lock();
        }
        let resume = self
            .inner
            .background_resume
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some((config, runtime)) = resume {
            if locked {
                let running = self
                    .inner
                    .background
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(background) = running {
                    runtime.spawn(async move {
                        background.stop().await;
                        tracing::info!("background mail sync stopped while locked");
                    });
                }
            } else {
                self.start_background_sync(config, &runtime);
            }
        }
        true
    }

    /// Whether the mail is locked ([`Self::set_locked`]).
    pub fn is_locked(&self) -> bool {
        self.inner.locked.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `Err(locked)` while the mail is locked. Called first by every command
    /// dispatcher, and again by [`Self::engine`], through which every mail
    /// operation goes.
    ///
    /// # Errors
    ///
    /// [`CommandError::locked`] while locked.
    pub fn check_unlocked(&self) -> Result<(), CommandError> {
        if self.is_locked() {
            Err(CommandError::locked())
        } else {
            Ok(())
        }
    }

    /// How many mail accounts there are, for a linked app's check-in (a count
    /// only, never which). Read also while locked: it opens no mail.
    pub async fn account_count(&self) -> Option<usize> {
        let engine = self.inner.engine.as_ref()?;
        engine
            .for_owner(OwnerId::local())
            .accounts()
            .await
            .ok()
            .map(|a| a.len())
    }

    /// Sends, Sent copies and actions that are running: the app does not exit
    /// while any runs.
    pub fn in_flight(&self) -> &InFlight {
        &self.inner.in_flight
    }

    pub(super) fn engine(&self) -> Result<&Engine, CommandError> {
        self.check_unlocked()?;
        self.inner
            .engine
            .as_ref()
            .ok_or_else(CommandError::engine_not_running)
    }

    /// The local owner's handle: every command goes through it.
    pub(crate) fn mail(&self) -> Result<OwnerHandle, CommandError> {
        Ok(self.engine()?.for_owner(OwnerId::local()))
    }

    fn hit(
        &self,
        window: impl FnOnce(&mut State) -> &mut Window,
        limit: impl FnOnce(&Policy) -> super::limits::WindowLimit,
    ) -> Result<(), CommandError> {
        let limit = limit(&self.inner.policy);
        let mut state = self.inner.lock_state();
        window(&mut state)
            .hit(limit, Instant::now())
            .map_err(CommandError::rate_limited)
    }

    fn slot(&self, kind: SlotKind) -> Result<Slot, CommandError> {
        let mut state = self.inner.lock_state();
        let policy = &self.inner.policy;
        match kind {
            SlotKind::Send => {
                if state.sending {
                    return Err(CommandError::mail_busy(
                        "Another message of yours is being sent. Wait a moment and try again.",
                    ));
                }
                state.sending = true;
            }
            SlotKind::Search => {
                if state.searching >= policy.searches_at_once {
                    return Err(CommandError::mail_busy(
                        "Other searches of yours are still running. Wait a moment and try again.",
                    ));
                }
                state.searching += 1;
            }
            SlotKind::Action => {
                if state.acting >= policy.actions_at_once {
                    return Err(CommandError::mail_busy(
                        "Other changes to your mail are still being made. Wait a moment and try \
                         again.",
                    ));
                }
                state.acting += 1;
            }
            SlotKind::Download => {
                if state.downloading >= policy.downloads_at_once {
                    return Err(CommandError::mail_busy(
                        "Other attachments of yours are still being saved. Wait for them to \
                         finish and try again.",
                    ));
                }
                state.downloading += 1;
            }
            SlotKind::Check => {
                if state.checking {
                    return Err(CommandError::mail_busy(
                        "WeMailIt is already checking a mail server. Wait for it to finish.",
                    ));
                }
                state.checking = true;
                state.check_turn += 1;
            }
        }
        Ok(Slot {
            inner: self.inner.clone(),
            kind,
            turn: state.check_turn,
        })
    }
}

/// What `mail_save_attachment` uses of the host.
impl MailHost {
    /// Sets the Save dialog `mail_save_attachment` asks where to save (the
    /// native one in the app, a stand-in in tests). Only the first call counts;
    /// without one, saving fails with `internal`.
    pub fn set_save_dialog(&self, dialog: Arc<dyn SaveDialog>) {
        let _ = self.inner.save_dialog.set(dialog);
    }

    pub(super) fn save_dialog(&self) -> Result<Arc<dyn SaveDialog>, CommandError> {
        self.inner
            .save_dialog
            .get()
            .cloned()
            .ok_or_else(CommandError::internal)
    }

    /// Counts one Search On The Mail Server, before anything is looked at.
    pub(super) fn hit_server_search(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.server_searches, |p| p.server_searches)
    }

    /// Counts one attachment save, before anything is looked at.
    pub(super) fn hit_download(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.downloads, |p| p.downloads)
    }

    /// Counts one Load Images request, before anything is looked at.
    pub(super) fn hit_load_images(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.image_loads, |p| p.image_loads)
    }

    /// Counts one pictures request, before anything is looked at.
    pub(super) fn hit_pictures(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.pictures, |p| p.pictures)
    }

    /// Sets the folder choice `mail_save_pictures` asks (the native one in
    /// the app, a stand-in in tests). Only the first call counts; without
    /// one, Save All fails with `internal`.
    pub fn set_folder_dialog(&self, dialog: Arc<dyn FolderDialog>) {
        let _ = self.inner.folder_dialog.set(dialog);
    }

    pub(super) fn folder_dialog(&self) -> Result<Arc<dyn FolderDialog>, CommandError> {
        self.inner
            .folder_dialog
            .get()
            .cloned()
            .ok_or_else(CommandError::internal)
    }

    /// The state of Save All for attachments (`mail_save_attachments`).
    pub(super) fn save_all_state(
        &self,
    ) -> std::sync::MutexGuard<'_, super::save_all::SaveAllState> {
        // Lists only: a panic while holding the lock leaves nothing unsafe.
        self.inner
            .save_all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one filter request (`mail_filters`, `mail_save_filters`) or
    /// vacation reply save (`mail_save_vacation`), before anything is looked
    /// at.
    pub(super) fn hit_filters(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.filters, |p| p.filters)
    }

    /// Counts one vacation reply read (`mail_vacation`), before anything is
    /// looked at (a window apart from the saves).
    pub(super) fn hit_vacation_reads(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.vacation_reads, |p| p.vacation_reads)
    }

    /// Counts one Apply To Mail Already Here request.
    pub(super) fn hit_filter_apply(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.filter_apply, |p| p.filter_apply)
    }

    /// Counts one contacts read (every contacts command but completion and
    /// starting a sync), before anything is looked at.
    pub(super) fn hit_contacts(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts, |p| p.contacts)
    }

    /// Counts one address completion, before anything is looked at.
    pub(super) fn hit_contacts_complete(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts_complete, |p| p.contacts_complete)
    }

    /// Counts one contacts sync started, before anything is looked at.
    pub(super) fn hit_contacts_sync(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts_sync, |p| p.contacts_sync)
    }

    /// Counts one contacts change or export, before anything is looked at.
    pub(super) fn hit_contacts_write(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts_write, |p| p.contacts_write)
    }

    /// Counts one `mail_contacts_recipients` (lists expanded), before
    /// anything is looked at.
    pub(super) fn hit_contacts_recipients(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts_recipients, |p| p.contacts_recipients)
    }

    /// Counts one Find Duplicates over a whole account, before anything is
    /// looked at.
    pub(super) fn hit_contacts_duplicates(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.contacts_duplicates, |p| p.contacts_duplicates)
    }

    /// Counts one calendar read or show/hide (every calendar command but
    /// starting a sync), before anything is looked at.
    pub(super) fn hit_calendar(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.calendar, |p| p.calendar)
    }

    /// Counts one calendar sync started, before anything is looked at.
    pub(super) fn hit_calendar_sync(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.calendar_sync, |p| p.calendar_sync)
    }

    /// Counts one calendar change (an event added, changed, deleted or
    /// restored, Settings â†’ Calendar saved, a reminder dismissed or
    /// snoozed), before anything is looked at.
    pub(super) fn hit_calendar_write(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.calendar_write, |p| p.calendar_write)
    }

    /// Counts one busy-time question of the Scheduling Assistant, before
    /// anything is looked at.
    pub(super) fn hit_calendar_free_busy(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.calendar_free_busy, |p| p.calendar_free_busy)
    }

    /// Counts one draft save or Drafts folder change, before anything is
    /// looked at.
    pub(super) fn hit_drafts(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.drafts, |p| p.drafts)
    }

    /// Counts one Drafts folder read or draft opened, before anything is
    /// looked at (a window apart from the saves).
    pub(super) fn hit_draft_reads(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.drafts_read, |p| p.drafts_read)
    }

    /// One of the mail action slots (as `mail_set_flags` and `mail_move`).
    pub(super) fn action_slot(&self) -> Result<Slot, CommandError> {
        self.slot(SlotKind::Action)
    }

    /// One of the saves that may run at once.
    pub(super) fn download_slot(&self) -> Result<Slot, CommandError> {
        self.slot(SlotKind::Download)
    }

    /// One of the send slots (as `mail_send`): Send Now of a scheduled
    /// message.
    pub(super) fn send_slot(&self) -> Result<Slot, CommandError> {
        self.slot(SlotKind::Send)
    }
}

/// What the account commands use of the host.
impl MailHost {
    /// Sets the confirmation Server Settings shows before the saved passwords
    /// go to a new host (the native dialog in the app, a stand-in in tests).
    /// Only the first call counts; without one, such a change fails with
    /// `internal` before anything is contacted.
    pub fn set_server_confirm(&self, confirm: Arc<dyn ServerConfirm>) {
        let _ = self.inner.server_confirm.set(confirm);
    }

    pub(super) fn server_confirm(&self) -> Result<Arc<dyn ServerConfirm>, CommandError> {
        self.inner
            .server_confirm
            .get()
            .cloned()
            .ok_or_else(CommandError::internal)
    }

    /// The desktop's limits.
    pub(super) fn policy(&self) -> Policy {
        self.inner.policy
    }

    /// Counts one account check (add, password change, detect).
    pub(super) fn hit_check(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.checks, |p| p.checks)
    }

    /// The one account check that may run at a time, and the receiver that
    /// `account_add_cancel` ([`Self::cancel_check`]) stops it with.
    pub(super) fn check_slot(
        &self,
    ) -> Result<(Slot, tokio::sync::oneshot::Receiver<()>), CommandError> {
        let slot = self.slot(SlotKind::Check)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inner.lock_state().cancel_check = Some(tx);
        Ok((slot, rx))
    }

    /// From here the running check can no longer be stopped.
    pub(super) fn keep_check(&self, slot: &Slot) {
        let mut state = self.inner.lock_state();
        // A check that was stopped meanwhile leaves the next one's Stop alone.
        if state.check_turn == slot.turn {
            state.cancel_check = None;
        }
    }

    /// Stops the running account check, if it can still be stopped, and gives
    /// its place back at once: the next Detect Settings or Add Account does
    /// not have to wait for the stopped one to wind down.
    pub(super) fn cancel_check(&self) {
        let mut state = self.inner.lock_state();
        if let Some(tx) = state.cancel_check.take() {
            let _ = tx.send(());
            state.checking = false;
            state.check_turn += 1;
        }
    }

    /// Records what a sync or check of `account` found, in the mail database
    /// (it survives a restart). A failure is logged by its code only: the
    /// status is a convenience, never a reason to fail the command.
    pub(super) async fn record_status(&self, account: AccountId, status: AccountStatus) {
        let Ok(mail) = self.mail() else { return };
        if let Err(e) = mail.record_sync_outcome(account, status.to_core()).await {
            if e.code != MailCode::NotFound {
                tracing::warn!(
                    code = e.code.as_str(),
                    "recording the account status failed"
                );
            }
        }
    }

    /// The password lock: password changes and the removal of a refused
    /// password take it, so a sync that ran with the old password can never
    /// remove a new one saved meanwhile (with [`Self::password_epoch`]).
    pub(super) async fn lock_passwords(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.passwords.lock().await
    }

    /// The account's password epoch (see `State::password_epochs`).
    pub(super) fn password_epoch(&self, account: AccountId) -> u64 {
        self.inner
            .lock_state()
            .password_epochs
            .get(&account.0)
            .copied()
            .unwrap_or(0)
    }

    /// Its passwords or servers change now: syncs that started before no
    /// longer count.
    pub(super) fn bump_password_epoch(&self, account: AccountId) {
        let mut state = self.inner.lock_state();
        let epoch = state.password_epochs.entry(account.0).or_insert(0);
        *epoch = epoch.wrapping_add(1);
    }

    /// Forgets everything kept in memory about a removed account (its
    /// Sent-copy outcomes), so an account added later under the same id
    /// inherits nothing; a sync of it still running no longer counts. Its
    /// status went with it from the mail database.
    pub(super) fn forget_account(&self, account: AccountId) {
        self.bump_password_epoch(account);
        self.inner.lock_copies().forget_account(account.0);
        // Save All results are kept by message, not account: forget them all.
        self.save_all_state().forget_results();
    }

    /// What a finished sync of `account` (started at password epoch `epoch`)
    /// leaves: its status ("Password Needed" for every refusal of the saved
    /// password, and when none is saved), and the saved IMAP password is
    /// removed, so it is not tried again and again (which could lock the
    /// mailbox), **only** when the IMAP server answered
    /// `NO [AUTHENTICATIONFAILED]` (RFC 5530: the password is wrong;
    /// [`AuthDetail::CredentialsRefused`]). A bare `NO`, `NO [ALERT]` or any
    /// other answer records "Password Needed" and keeps the password (it may be
    /// a locked or disabled mailbox, not a wrong password). No saved password
    /// ([`AuthDetail::NoSavedPassword`]) records the status and calls no
    /// removal (Credential Manager has answered "not found" for an entry that
    /// exists). A timeout, a network error or "try later" removes nothing.
    /// Nothing at all when the account's passwords or servers changed since
    /// the sync started. A background sync ([`SyncMode::Background`]) never
    /// records Cannot Connect: a laptop that wakes up offline, or a network
    /// that comes and goes, would otherwise show every account as Cannot
    /// Connect until the next sync; the account keeps the state it showed until
    /// a sync works or one you press fails (it is tried again with the
    /// scheduler's backoff meanwhile). Nor does it ever remove a password:
    /// with nobody there it records Password Needed and the account is parked
    /// with its password kept; a Sync you press (or one that joined the
    /// background sync, with the epoch it started at) removes it.
    pub(super) async fn after_sync(
        &self,
        mail: &OwnerHandle,
        account: AccountId,
        epoch: u64,
        result: Result<(), &wemailit_core::MailError>,
        mode: SyncMode,
    ) {
        let Some((status, remove)) = to_record(result, mode) else {
            return;
        };
        let _passwords = self.lock_passwords().await;
        if self.password_epoch(account) != epoch {
            return;
        }
        if remove {
            if let Err(e) = mail
                .remove_password(account, SecretKind::ImapPassword)
                .await
            {
                if e.code != MailCode::NotFound {
                    tracing::warn!(code = e.code.as_str(), "removing a refused password failed");
                }
            }
        }
        self.record_status(account, status).await;
    }
}

/// What a finished sync records ([`MailHost::after_sync`]): the status, and
/// whether the saved password is removed; `None` for nothing.
fn to_record(
    result: Result<(), &wemailit_core::MailError>,
    mode: SyncMode,
) -> Option<(AccountStatus, bool)> {
    match result {
        Ok(()) => Some((AccountStatus::Connected, false)),
        Err(e) => match AccountStatus::after_failure(e)? {
            AccountStatus::CannotConnect if mode == SyncMode::Background => None,
            // Nobody is there: the refused password is kept (parked); only a
            // Sync the person presses (or one that joined) removes it.
            status => Some((
                status,
                mode == SyncMode::Manual
                    && status == AccountStatus::PasswordNeeded
                    && e.auth == Some(AuthDetail::CredentialsRefused),
            )),
        },
    }
}

/// Runs command `name` with `args` (the JSON object `invoke` sent).
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not a mail command.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    // A locked app answers nothing, before the arguments are read.
    let result = match host.check_unlocked() {
        Ok(()) => run(host, name, args).await,
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        // The command and the code only: never arguments or content.
        if err.status >= 500 {
            tracing::warn!(command = name, code = err.code.as_str(), "command failed");
        } else {
            tracing::debug!(command = name, code = err.code.as_str(), "command refused");
        }
    }
    result
}

async fn run(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    let limit = match name {
        "mail_send" | "mail_save_draft" | "mail_schedule_send" => {
            max_request_bytes(host.engine()?.limits())
        }
        "mail_save_filters" => super::filters::MAX_FILTERS_ARGS_BYTES,
        "mail_apply_filter" => super::filters::MAX_APPLY_ARGS_BYTES,
        "mail_save_vacation" => super::vacation::MAX_VACATION_ARGS_BYTES,
        "mail_contact_create" | "mail_contact_update" => {
            super::contacts_write::MAX_CONTACT_ARGS_BYTES
        }
        "mail_list_create" | "mail_list_update" => super::contacts_lists::MAX_LIST_ARGS_BYTES,
        "mail_calendar_event_create" | "mail_calendar_event_update" => {
            super::calendar_write::MAX_EVENT_ARGS_BYTES
        }
        "mail_calendar_import_read" => super::calendar_subscribe::MAX_IMPORT_ARGS_BYTES,
        "mail_signature_create" | "mail_signature_save" => {
            super::signatures::MAX_SIGNATURE_ARGS_BYTES
        }
        "mail_template_create" | "mail_template_save" => super::signatures::MAX_TEMPLATE_ARGS_BYTES,
        _ => MAX_ARGS_BYTES,
    };
    if json_size(&args, limit) > limit {
        return Err(CommandError::payload_too_large());
    }
    match name {
        "mail_accounts" => to_json(accounts(host, parse(args)?).await),
        "mail_folders" => to_json(folders(host, parse(args)?).await),
        "mail_conversations" => to_json(conversations(host, parse(args)?).await),
        "mail_conversation" => to_json(conversation(host, parse(args)?).await),
        "mail_search" => to_json(search(host, parse(args)?).await),
        "mail_body" => to_json(body(host, parse(args)?).await),
        "mail_load_images" => to_json(load_images(host, parse(args)?).await),
        "mail_limits" => to_json(limits(host, parse(args)?)),
        "mail_sync_account" => to_json(sync_account(host, parse(args)?).await),
        "mail_set_flags" => to_json(set_flags(host, parse(args)?).await),
        "mail_move" => to_json(move_messages(host, parse(args)?).await),
        "mail_send" => to_json(send(host, parse(args)?).await),
        "mail_sent_copy" => to_json(sent_copy(host, parse(args)?).await),
        "mail_sync_settings" => to_json(sync_settings(host, parse(args)?)),
        "mail_set_sync_settings" => to_json(set_sync_settings(host, parse(args)?).await),
        "mail_sync_status" => to_json(sync_status(host, parse(args)?).await),
        "mail_filters" => to_json(super::filters::filters(host, parse(args)?).await),
        "mail_save_filters" => to_json(super::filters::save_filters(host, args).await),
        "mail_apply_filter" => to_json(super::filters::apply_filter(host, args).await),
        "mail_vacation" => to_json(super::vacation::vacation(host, parse(args)?).await),
        "mail_save_vacation" => to_json(super::vacation::save_vacation(host, args).await),
        name if super::contacts::CONTACTS_COMMANDS.contains(&name) => {
            super::contacts::dispatch(host, name, args).await
        }
        name if super::contacts_write::CONTACTS_WRITE_COMMANDS.contains(&name) => {
            super::contacts_write::dispatch(host, name, args).await
        }
        name if super::contacts_lists::LIST_COMMANDS.contains(&name) => {
            super::contacts_lists::dispatch(host, name, args).await
        }
        name if super::contacts_merge::MERGE_COMMANDS.contains(&name) => {
            super::contacts_merge::dispatch(host, name, args).await
        }
        name if super::calendar::CALENDAR_COMMANDS.contains(&name) => {
            super::calendar::dispatch(host, name, args).await
        }
        name if super::calendar_write::CALENDAR_WRITE_COMMANDS.contains(&name) => {
            super::calendar_write::dispatch(host, name, args).await
        }
        name if super::calendar_subscribe::CALENDAR_SUBSCRIBE_COMMANDS.contains(&name) => {
            super::calendar_subscribe::dispatch(host, name, args).await
        }
        name if super::calendar_meeting::CALENDAR_MEETING_COMMANDS.contains(&name) => {
            super::calendar_meeting::dispatch(host, name, args).await
        }
        "mail_calendar_free_busy" => super::calendar_freebusy::free_busy(host, args).await,
        name if super::drafts::DRAFTS_COMMANDS.contains(&name) => {
            super::drafts::dispatch(host, name, args).await
        }
        name if super::pictures::PICTURES_COMMANDS.contains(&name) => {
            super::pictures::dispatch(host, name, args).await
        }
        name if super::tags::TAG_COMMANDS.contains(&name) => {
            super::tags::dispatch(host, name, args).await
        }
        name if super::search::SEARCH_COMMANDS.contains(&name) => {
            super::search::dispatch(host, name, args).await
        }
        name if super::signatures::SIGNATURE_COMMANDS.contains(&name) => {
            super::signatures::dispatch(host, name, args).await
        }
        name if super::later::LATER_COMMANDS.contains(&name) => {
            super::later::dispatch(host, name, args).await
        }
        _ => Err(CommandError::not_found()),
    }
}

/// The size of `value` as JSON, roughly (strings by their bytes), counting no
/// further than `stop`.
pub(super) fn json_size(value: &Value, stop: usize) -> usize {
    let mut size = 0usize;
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        size = size.saturating_add(match v {
            Value::Null | Value::Bool(_) | Value::Number(_) => 8,
            Value::String(s) => s.len() + 2,
            Value::Array(items) => {
                stack.extend(items.iter());
                2 + items.len()
            }
            Value::Object(map) => {
                for (k, item) in map {
                    size = size.saturating_add(k.len() + 4);
                    stack.push(item);
                }
                2
            }
        });
        if size > stop {
            break;
        }
    }
    size
}

/// The arguments as `T`: wrong types and unknown fields are `400 invalid_body`
/// (the parser's detail is not echoed).
pub(super) fn parse<T: DeserializeOwned>(args: Value) -> Result<T, CommandError> {
    serde_json::from_value(args).map_err(|_| CommandError::invalid_body())
}

pub(super) fn to_json<T: Serialize>(
    result: Result<T, CommandError>,
) -> Result<Value, CommandError> {
    serde_json::to_value(result?).map_err(|_| CommandError::internal())
}

/// A positive id; anything else is "not found", like an unknown or foreign id
/// (the server's `parse_id`).
pub(super) fn id(value: i64) -> Result<i64, CommandError> {
    if value > 0 {
        Ok(value)
    } else {
        Err(CommandError::not_found())
    }
}

/// An offset or page size: a whole number in `range`, else `422` on `field`.
pub(super) fn bounded(
    value: Option<i64>,
    default: u32,
    range: std::ops::RangeInclusive<u32>,
    field: &str,
    message: &str,
) -> Result<u32, CommandError> {
    match value {
        None => Ok(default),
        Some(v) => u32::try_from(v)
            .ok()
            .filter(|v| range.contains(v))
            .ok_or_else(|| CommandError::problem(field, "invalid", message)),
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

async fn accounts(host: &MailHost, _: NoArgs) -> Result<Vec<MailAccountView>, CommandError> {
    let list = host.mail()?.accounts().await.map_err(|e| mail_error(&e))?;
    Ok(list.into_iter().map(Into::into).collect())
}

async fn folders(host: &MailHost, args: AccountArgs) -> Result<Vec<MailFolderView>, CommandError> {
    let account = AccountId(id(args.account_id)?);
    let list = host
        .mail()?
        .list_folders(account)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(list.into_iter().map(Into::into).collect())
}

async fn conversations(
    host: &MailHost,
    args: ConversationsArgs,
) -> Result<ConversationPageView, CommandError> {
    let folder = FolderId(id(args.folder_id)?);
    let message = "Use a whole number (limit: 1 to 500).";
    let paging = Paging {
        offset: bounded(args.offset, 0, 0..=u32::MAX, "offset", message)?,
        limit: bounded(args.limit, DEFAULT_PAGE, 1..=MAX_PAGE, "limit", message)?,
    };
    let page = host
        .mail()?
        .list_conversations(folder, paging)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(page.into())
}

async fn conversation(
    host: &MailHost,
    args: ConversationArgs,
) -> Result<ConversationView, CommandError> {
    let conversation = ConversationId(id(args.conversation_id)?);
    let c = host
        .mail()?
        .conversation(conversation)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(c.into())
}

/// Stops a search's store work when dropped.
struct CancelOnDrop(wemailit_core::SearchControl);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn search_problem(code: &str, message: &str) -> CommandError {
    CommandError::problem("q", code, message)
}

// Each request field checked in the server's order, then the page mapped.
#[allow(clippy::too_many_lines)]
async fn search(host: &MailHost, args: SearchArgs) -> Result<SearchPageView, CommandError> {
    host.hit(|s| &mut s.searches, |p| p.searches)?;
    let mail = host.mail()?;
    let limits = host.engine()?.limits().clone();
    let request = args.request;
    let max_page = limits.max_search_results;
    let mut query = SearchQuery::new("");
    query.paging = Paging {
        offset: bounded(
            request.offset,
            0,
            0..=u32::MAX,
            "offset",
            "Use a whole number.",
        )?,
        limit: DEFAULT_SEARCH_PAGE.min(max_page),
    };
    if let Some(account) = request.account_id {
        query.account = Some(AccountId(id(account)?));
    }
    if let Some(folder) = request.folder_id {
        query.folder = Some(FolderId(id(folder)?));
    }
    query.paging.limit = bounded(
        request.limit,
        query.paging.limit,
        1..=max_page,
        "limit",
        &format!("Use a whole number (limit: 1 to {max_page})."),
    )?;
    if query.paging.offset >= wemailit_core::SEARCH_MAX_RESULTS {
        return Err(CommandError::problem(
            "offset",
            "too_far",
            &format!(
                "Only the first {} results can be shown. Add words or filters.",
                wemailit_core::SEARCH_MAX_RESULTS
            ),
        ));
    }
    query.include_junk_and_trash = request.include_junk_and_trash.unwrap_or(false);
    query.sort = match request.sort.unwrap_or_default() {
        super::wire::SearchSortWire::Newest => wemailit_core::SearchSort::Newest,
        super::wire::SearchSortWire::Oldest => wemailit_core::SearchSort::Oldest,
    };
    let filters = &mut query.filters;
    filters.from = request.from;
    filters.sent_to = request.sent_to;
    filters.subject = request.subject;
    filters.after = request.after;
    filters.before = request.before;
    filters.has_attachment = request.has_attachment.unwrap_or(false);
    filters.unread = request.unread.unwrap_or(false);
    filters.flagged = request.flagged.unwrap_or(false);
    if let Some(keywords) = request.keywords.filter(|k| !k.is_empty()) {
        if keywords.len() > wemailit_core::SEARCH_MAX_KEYWORDS {
            return Err(CommandError::problem(
                "keywords",
                "too_many",
                "This filter names too many things.",
            ));
        }
        filters.keywords = Some(wemailit_core::KeywordFilter::AnyOf(keywords));
    }
    if let Some(folders) = request.folder_ids {
        if folders.len() > wemailit_core::SEARCH_MAX_FILTER_FOLDERS {
            return Err(CommandError::problem(
                "folderIds",
                "too_many",
                "This filter names too many things.",
            ));
        }
        for folder in folders {
            filters.folders.push(FolderId(id(folder)?));
        }
    }
    let blank = |t: &Option<String>| t.as_deref().is_none_or(|t| t.trim().is_empty());
    let any_filter = !blank(&filters.from)
        || !blank(&filters.sent_to)
        || !blank(&filters.subject)
        || filters.after.is_some()
        || filters.before.is_some()
        || filters.has_attachment
        || filters.unread
        || filters.flagged
        || filters.keywords.is_some()
        || !filters.folders.is_empty();
    match request.q {
        Some(text) if !text.trim().is_empty() => query.text = text,
        _ if any_filter => {}
        _ => return Err(search_problem("required", "Enter something to search for.")),
    }
    // The slot moves into the engine's store work and counts until that work
    // has ended; if this command is dropped, the guard stops the store query.
    let slot = host.slot(SlotKind::Search)?;
    query.control.hold(slot);
    let _cancel = CancelOnDrop(query.control.clone());
    match mail.search(query).await {
        Ok(page) => Ok(page.into()),
        Err(e) if e.code == MailCode::InvalidInput => {
            // The server's answers, field by field.
            let (field, code, message) = match e.field {
                Some("search.from") => ("from", "too_long", None),
                Some("search.sent_to") => ("sentTo", "too_long", None),
                Some("search.subject") => ("subject", "too_long", None),
                Some("search.after") => (
                    "after",
                    "invalid",
                    Some("The first day must come before the last day.".to_owned()),
                ),
                Some("search.keywords") => (
                    "keywords",
                    "too_many",
                    Some("This filter names too many things.".to_owned()),
                ),
                Some("search.folders") => (
                    "folderIds",
                    "too_many",
                    Some("This filter names too many things.".to_owned()),
                ),
                Some("search.offset") => (
                    "offset",
                    "too_far",
                    Some(format!(
                        "Only the first {} results can be shown. Add words or filters.",
                        wemailit_core::SEARCH_MAX_RESULTS
                    )),
                ),
                _ => ("q", "too_long", None),
            };
            let message = message.unwrap_or_else(|| {
                format!(
                    "Use at most {} characters and {} words.",
                    limits.max_search_chars, limits.max_search_words
                )
            });
            Err(CommandError::problem(field, code, &message))
        }
        Err(e) if e.code == MailCode::Timeout => Err(search_problem(
            "too_broad",
            "This search takes too long. Add more words, or longer ones.",
        )),
        Err(e) => Err(mail_error(&e)),
    }
}

/// Load Images (the server's `POST /mail/messages/{messageId}/images`): the
/// engine fetches the pictures of this message itself (never the webview),
/// never in Junk; the frame then shows `/{messageId}-images`
/// ([`crate::mail_frame`]).
async fn load_images(host: &MailHost, args: MessageArgs) -> Result<RemoteImagesView, CommandError> {
    // Every request counts, also one that only probes ids (the server's
    // `mail_images` limit).
    host.hit_load_images()?;
    let message = MessageId(id(args.message_id)?);
    let mail = host.mail()?;
    // The owner-scoped lookup first, as on the server.
    mail.message(message).await.map_err(|e| mail_error(&e))?;
    match mail.load_remote_images(message).await {
        Ok(report) => Ok(report.into()),
        Err(e) if e.code == MailCode::Refused => Err(images_in_junk()),
        Err(e) if e.code == MailCode::Busy => Err(CommandError::mail_busy(
            "Images were not loaded: WeMailIt is busy.",
        )),
        Err(e) => Err(mail_error(&e)),
    }
}

/// Load Images in Junk (the server's `409 conflict`).
pub(super) fn images_in_junk() -> CommandError {
    CommandError::new(409, ErrorCode::Conflict, "Images are never loaded in Junk.")
}

async fn body(host: &MailHost, args: MessageArgs) -> Result<MessageBodyView, CommandError> {
    let message = MessageId(id(args.message_id)?);
    let mail = host.mail()?;
    // The owner-scoped lookup first, as on the server.
    mail.message(message).await.map_err(|e| mail_error(&e))?;
    let body = mail.fetch_body(message).await.map_err(|e| mail_error(&e))?;
    // The status and counts only; the HTML itself is never returned: the
    // window shows it in the sandboxed frame from the mail frame scheme
    // (`crate::mail_frame`).
    let html = if body.html.is_some() {
        match mail.html_status(message).await {
            Ok(status) => MessageHtmlView::of(status),
            Err(e) if e.code == MailCode::Busy => {
                Some(MessageHtmlView::not_shown(MessageHtmlStatus::Busy))
            }
            Err(e) => return Err(mail_error(&e)),
        }
    } else {
        None
    };
    Ok(MessageBodyView {
        message_id: body.message_id.0.to_string(),
        text: body.text,
        has_html: body.html.is_some(),
        html,
        attachments: body
            .attachments
            .into_iter()
            .map(|a| MailAttachmentView {
                forwardable: wemailit_core::forwardable(&a),
                index: a.index,
                content_id: a.content_id.filter(|_| a.inline),
                filename: a.filename,
                content_type: a.content_type,
                size: a.size,
                inline: a.inline,
            })
            .collect(),
    })
}

fn limits(host: &MailHost, _: NoArgs) -> Result<MailLimitsView, CommandError> {
    Ok(MailLimitsView::of(host.engine()?.limits()))
}

// ---------------------------------------------------------------------------
// Sync
// ---------------------------------------------------------------------------

/// Starts a sync in a task of its own and waits for it up to the policy's
/// `sync_wait`; a longer sync goes on ("running").
///
/// It runs in the one sync slot ([`SyncSlots::sync_pressed`]): while a
/// background sync of the same account runs, this joins it (waits for it and
/// answers with its result, recorded as this Sync's own); a background sync
/// of another account gives way first. If a joined background sync gave way
/// or was stopped, this one takes the slot and runs itself. A Sync of another
/// account pressed earlier and still running is waited for (presses take
/// turns); only one of the same account answers `sync_in_progress`. A Sync
/// that worked pushes the account's next background sync one interval on.
async fn sync_account(host: &MailHost, args: AccountArgs) -> Result<SyncResultView, CommandError> {
    let account = AccountId(id(args.account_id)?);
    host.hit(|s| &mut s.syncs, |p| p.syncs)?;
    let mail = host.mail()?;
    let task_host = host.clone();
    let task = tokio::spawn(async move {
        let run_host = task_host.clone();
        let run_mail = mail.clone();
        let pressed = task_host
            .inner
            .sync_slots
            .sync_pressed(&(), Some(account), |slot| async move {
                let _slot = slot;
                run_account_sync(&run_host, &run_mail, account).await
            })
            .await
            .map_err(|_| CommandError::sync_in_progress())?;
        let result = match pressed {
            PressedSync::Ran(result) => result,
            PressedSync::Joined(shared) => {
                task_host
                    .after_sync(
                        &mail,
                        account,
                        shared.epoch,
                        shared.result.as_ref().map(|_| ()),
                        SyncMode::Manual,
                    )
                    .await;
                shared.result
            }
        };
        if result.is_ok() {
            task_host.report_manual_sync(account);
        }
        result.map(SyncResultView::from).map_err(|e| mail_error(&e))
    });
    match tokio::time::timeout(host.inner.policy.sync_wait, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(CommandError::internal()),
        Err(_) => Ok(SyncResultView::running()),
    }
}

/// Whether a sync was asked for or runs by itself ([`MailHost::after_sync`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SyncMode {
    /// `mail_sync_account` (also one that joined a background sync), and
    /// account checks.
    Manual,
    /// Background sync: records no Cannot Connect.
    Background,
}

/// The password epoch of `account` now, read under the password lock: a
/// password change or a Server Settings check holds it while it runs and bumps
/// the epoch, so a sync that reads it first either waits for that and reads
/// the new epoch, or started before it and its outcome counts for nothing.
async fn current_epoch(host: &MailHost, account: AccountId) -> u64 {
    let _passwords = host.lock_passwords().await;
    host.password_epoch(account)
}

/// Syncs `account` for `mail_sync_account`, in the sync slot the caller holds,
/// and records what it found ([`MailHost::after_sync`]).
async fn run_account_sync(host: &MailHost, mail: &OwnerHandle, account: AccountId) -> SyncResult {
    let epoch = current_epoch(host, account).await;
    let result = mail.sync_account(account).await;
    // Kept for the Accounts page and the main window (also when the command
    // stopped waiting).
    host.after_sync(
        mail,
        account,
        epoch,
        result.as_ref().map(|_| ()),
        SyncMode::Manual,
    )
    .await;
    result
}

// ---------------------------------------------------------------------------
// Background sync
// ---------------------------------------------------------------------------

/// How often each account syncs by itself on the desktop at most: the
/// person's choice in Settings â†’ Mail ([`SyncChoice`]) can only make it less
/// frequent, or turn it off ("Only When I Press Sync").
pub const BACKGROUND_SYNC_INTERVAL: Duration = wemailit_core::background::DEFAULT_INTERVAL;

/// The file in the data directory that keeps the choice.
pub const SYNC_SETTINGS_FILE: &str = "sync-settings.json";

/// What [`SYNC_SETTINGS_FILE`] holds.
#[derive(Debug, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedSyncSettings {
    choice: String,
}

/// How often the desktop reads its accounts again for background sync.
pub const BACKGROUND_REFRESH: Duration = Duration::from_secs(15);

/// The desktop's background sync numbers: every [`BACKGROUND_SYNC_INTERVAL`]
/// per account with the shared jitter and backoff, one sync at a time (the
/// desktop's one sync slot), its accounts read again every
/// [`BACKGROUND_REFRESH`], and an account's first sync 10 to 40 seconds after
/// it is first seen: after the app starts, or within 15 seconds of being
/// added (so 10 to 55 seconds after that).
pub fn background_sync_config() -> BackgroundSyncConfig {
    let mut config = BackgroundSyncConfig::every(BACKGROUND_SYNC_INTERVAL);
    config.first_delay = Duration::from_secs(10);
    config.first_spread = Duration::from_secs(30);
    config.refresh = BACKGROUND_REFRESH;
    config
}

/// The desktop as a [`BackgroundHost`]: every account of the local owner, in
/// one group. An account whose last sync or check found "Password Needed" is
/// not ready (the saved password was refused, or is missing) until a password
/// change, a check or a Sync that works records something else; its password
/// epoch is the credential token. A sync takes the one sync slot (see
/// [`SyncSlots`]: a Sync of the same account pressed meanwhile joins it, one
/// of another account makes it give way) and records what it found with
/// [`MailHost::after_sync`] in [`SyncMode::Background`]. After a mail sync
/// that worked, the account's contacts sync runs (when the engine finds it
/// due) in the slot taken again with
/// [`SyncSlots::begin_background_after`]: any Sync pressed makes it give
/// way.
///
/// Holds the host weakly: the loop it drives is owned by the host.
#[derive(Debug)]
struct DesktopSync {
    inner: std::sync::Weak<Inner>,
}

impl DesktopSync {
    fn host(&self) -> Option<MailHost> {
        self.inner.upgrade().map(|inner| MailHost { inner })
    }
}

impl BackgroundHost for DesktopSync {
    type Key = AccountId;

    async fn candidates(&self) -> Result<Vec<Candidate<AccountId>>, CandidatesUnavailable> {
        let Some(host) = self.host() else {
            return Ok(Vec::new());
        };
        let Ok(mail) = host.mail() else {
            return Ok(Vec::new());
        };
        // "Only When I Press Sync": no account syncs by itself.
        let choice = host.sync_choice();
        let Some(minutes) = choice.minutes() else {
            return Ok(Vec::new());
        };
        // The default follows the app's own interval (`None`).
        let interval =
            (choice != SyncChoice::Every5).then(|| Duration::from_secs(u64::from(minutes) * 60));
        let accounts = mail.accounts().await.map_err(|_| CandidatesUnavailable)?;
        let mut out = Vec::with_capacity(accounts.len());
        for account in accounts {
            let recorded = mail
                .sync_outcome(account.id)
                .await
                .map_err(|_| CandidatesUnavailable)?;
            let refused =
                recorded.is_some_and(|r| r.outcome == wemailit_core::SyncOutcome::PasswordNeeded);
            out.push(Candidate {
                key: account.id,
                group: String::new(),
                ready: !refused,
                credential: host.password_epoch(account.id),
                interval,
            });
        }
        Ok(out)
    }

    async fn sync(&self, account: AccountId) -> Attempt {
        let Some(host) = self.host() else {
            return Attempt::Skipped;
        };
        let Ok(mail) = host.mail() else {
            return Attempt::Skipped;
        };
        // Chosen meanwhile: "Only When I Press Sync" starts nothing more.
        if host.sync_choice() == SyncChoice::Manual {
            return Attempt::Skipped;
        }
        // Read before the slot is taken: waiting for the password lock (a
        // password change or a Server Settings check holds it) never holds
        // the slot, so a Sync pressed meanwhile is not kept waiting.
        let epoch = current_epoch(&host, account).await;
        let Some(slot) = host.inner.sync_slots.begin_background(&(), account) else {
            return Attempt::Busy;
        };
        let result = slot
            .until_give_way(mail.sync_account_in_background(account))
            .await
            .unwrap_or_else(|| Err(gave_way_error()));
        // Recorded in a task of its own: it waits for the password lock, and
        // a Sync of another account pressed meanwhile is not kept waiting for
        // that (the slot gives way; the task goes on and records it once the
        // lock is free, a Sync that joined recording the same result). It
        // counts as mail work (`in_flight`, waited for before the app exits)
        // and holds the host only weakly until it runs.
        let recording = tokio::spawn({
            let work = host.inner.in_flight.start();
            let weak = Arc::downgrade(&host.inner);
            let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
            async move {
                let _work = work;
                let Some(host) = weak.upgrade().map(|inner| MailHost { inner }) else {
                    return;
                };
                let Ok(mail) = host.mail() else { return };
                host.after_sync(
                    &mail,
                    account,
                    epoch,
                    outcome.as_ref().copied(),
                    SyncMode::Background,
                )
                .await;
            }
        });
        let _ = slot.until_give_way(recording).await;
        // The slot is let go before a Sync that joined answers with this.
        let attempt = slot.finish(Shared { epoch, result });
        // Then the account's contacts (when due), in the slot taken again:
        // never beside the mail sync, and any Sync pressed meanwhile (also
        // of this account) makes it give way. Its outcome never changes the
        // mail schedule or the saved password.
        if attempt == Attempt::Synced {
            if let Some(after) = host.inner.sync_slots.begin_background_after(&(), account) {
                // Contacts, then calendars (once asked for), one after the
                // other in the same slot.
                let work = async {
                    let contacts = mail.sync_contacts_in_background(account).await;
                    let calendars = mail.sync_calendars_in_background(account).await;
                    // Then the subscribed calendars that are due, read by
                    // this computer from their sites (never the mail
                    // server; a few a pass, the rest at the next one).
                    let subscriptions = mail.refresh_due_subscriptions().await;
                    (contacts, calendars, subscriptions)
                };
                match after.until_give_way(work).await {
                    Some((contacts, calendars, subscriptions)) => {
                        if let Err(e) = subscriptions {
                            tracing::warn!(
                                account = account.0,
                                code = e.code.as_str(),
                                "background calendar subscriptions failed"
                            );
                        }
                        if let Err(e) = contacts {
                            tracing::warn!(
                                account = account.0,
                                code = e.code.as_str(),
                                "background contacts sync failed"
                            );
                        }
                        if let Err(e) = calendars {
                            tracing::warn!(
                                account = account.0,
                                code = e.code.as_str(),
                                "background calendar sync failed"
                            );
                        }
                    }
                    None => {
                        tracing::debug!(account = account.0, "background contacts sync gave way");
                    }
                }
            }
        }
        attempt
    }

    /// The account's Inbox watched with IMAP IDLE ([`wemailit_core::watch`]).
    /// A refused password is recorded as for a background sync (Password
    /// Needed, through [`MailHost::after_sync`]), so the account leaves
    /// background sync until a new password is entered.
    async fn watch(&self, account: AccountId, control: WatchControl) -> Watched {
        let Some(host) = self.host() else {
            return Watched::Skipped;
        };
        let Ok(mail) = host.mail() else {
            return Watched::Skipped;
        };
        if host.sync_choice() == SyncChoice::Manual {
            return Watched::Skipped;
        }
        let epoch = current_epoch(&host, account).await;
        let result = mail.watch_inbox(account, control).await;
        let watched = Watched::of(&result);
        if watched == Watched::PasswordRefused {
            if let Err(e) = &result {
                host.after_sync(&mail, account, epoch, Err(e), SyncMode::Background)
                    .await;
            }
        }
        watched
    }
}

impl MailHost {
    /// Starts background sync with `config` on `runtime`, unless it runs
    /// already or the engine did not start. While the mail is locked it is
    /// only remembered, and starts when the lock is lifted.
    pub fn start_background_sync(
        &self,
        config: BackgroundSyncConfig,
        runtime: &tokio::runtime::Handle,
    ) {
        if self.inner.engine.is_none() {
            return;
        }
        *self
            .inner
            .background_resume
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((config.clone(), runtime.clone()));
        if self.is_locked() {
            return;
        }
        let mut running = self
            .inner
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if running.as_ref().is_some_and(|b| !b.is_finished()) {
            return;
        }
        let host = Arc::new(DesktopSync {
            inner: Arc::downgrade(&self.inner),
        });
        *running = Some(BackgroundSync::spawn(host, config, runtime));
        tracing::info!("background mail sync is on");
    }

    /// Whether background sync runs.
    pub fn background_sync_running(&self) -> bool {
        self.inner
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|b| !b.is_finished())
    }

    /// How many Syncs wait for the running background sync now (tests).
    #[doc(hidden)]
    pub fn joined_background_syncs(&self) -> usize {
        self.inner.sync_slots.joined(&())
    }

    /// Whether a sync (pressed or in the background) runs now (tests).
    #[doc(hidden)]
    pub fn sync_running(&self) -> bool {
        self.inner.sync_slots.is_running(&())
    }

    /// A Sync of `account` the person pressed worked: told to background sync.
    fn report_manual_sync(&self, account: AccountId) {
        let manual: Option<ManualSyncs<AccountId>> = self
            .inner
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(BackgroundSync::manual_syncs);
        if let Some(manual) = manual {
            manual.synced(account);
        }
    }

    /// Stops background sync and waits until it and the sync it runs have
    /// ended (a sync stopped half-way keeps what it synced). Does nothing when
    /// it does not run.
    pub async fn stop_background_sync(&self) {
        // For good: an unlock does not start it again.
        self.inner
            .background_resume
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let running = self
            .inner
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(background) = running {
            background.stop().await;
            tracing::info!("background mail sync stopped");
        }
    }

    /// Where the background sync choice is saved (`<data dir>/`
    /// [`SYNC_SETTINGS_FILE`]), and reads it from there. Only the first call
    /// counts. A missing, unreadable or unknown file leaves the default
    /// (every 5 minutes); only an unreadable one is logged, by kind.
    pub fn set_settings_file(&self, path: PathBuf) {
        if let Some(choice) = read_sync_settings(&path) {
            *self.lock_choice() = choice;
        }
        let _ = self.inner.settings_file.set(path);
    }

    fn lock_choice(&self) -> std::sync::MutexGuard<'_, SyncChoice> {
        self.inner
            .sync_choice
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// How often mail syncs by itself, as chosen.
    pub fn sync_choice(&self) -> SyncChoice {
        *self.lock_choice()
    }

    /// Saves `choice` (to the settings file, if there is one) and uses it
    /// from the next refresh of background sync (within 15 seconds).
    ///
    /// # Errors
    ///
    /// `internal` when the file cannot be written; the choice in use is then
    /// unchanged.
    async fn save_sync_choice(&self, choice: SyncChoice) -> Result<(), CommandError> {
        // One save at a time, from the write to the choice in use.
        let _saving = self.inner.saving_choice.lock().await;
        if let Some(path) = self.inner.settings_file.get().cloned() {
            tokio::task::spawn_blocking(move || write_sync_settings(&path, choice))
                .await
                .map_err(|_| CommandError::internal())?
                .map_err(|err| {
                    tracing::warn!(kind = ?err.kind(), "saving the sync choice failed");
                    CommandError::internal()
                })?;
        }
        *self.lock_choice() = choice;
        Ok(())
    }

    /// What background sync publishes now (`None` while it does not run).
    fn background_status(&self) -> Option<wemailit_core::background::StatusBoard<AccountId>> {
        self.inner
            .background
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|b| !b.is_finished())
            .map(BackgroundSync::status)
    }

    /// Whether exiting must wait: background sync runs, or sends, Sent copies
    /// or mail changes do ([`Self::wind_down`]).
    pub fn needs_wind_down(&self) -> bool {
        self.in_flight().count() > 0 || self.background_sync_running()
    }

    /// Before the app exits: stops background sync (at most `stop_wait`; its
    /// running sync ends, keeping what it synced, so no sync outlives the
    /// engine), then waits for sends, Sent copies and mail changes, at most
    /// `grace`. Returns whether that work finished in time.
    pub async fn wind_down(&self, stop_wait: Duration, grace: Duration) -> bool {
        if tokio::time::timeout(stop_wait, self.stop_background_sync())
            .await
            .is_err()
        {
            tracing::warn!("background mail sync did not stop in time");
        }
        let work = self.in_flight().clone();
        if work.count() > 0 {
            tracing::info!(running = work.count(), "waiting for mail work before exit");
        }
        work.wait_idle(grace).await
    }
}

/// The largest settings file read: the app writes a few dozen bytes.
const MAX_SYNC_SETTINGS_BYTES: u64 = 1024;

/// Why a settings file that exists was not used (logged by kind only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnreadSettings {
    TooLarge,
    NotJson,
    UnknownChoice,
}

/// The choice in `path`, if it holds one this app knows. A file that exists
/// but is too large or does not parse is logged by kind (never its content)
/// and leaves the default.
fn read_sync_settings(path: &Path) -> Option<SyncChoice> {
    use std::io::Read as _;
    // At most one byte more than allowed is ever read, from the file that was
    // opened (no size check of a path that could change before the read).
    let read = std::fs::File::open(path).and_then(|file| {
        let mut bytes = Vec::new();
        file.take(MAX_SYNC_SETTINGS_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            tracing::warn!(kind = ?err.kind(), "reading the sync choice failed");
            return None;
        }
    };
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_SYNC_SETTINGS_BYTES {
        tracing::warn!(kind = ?UnreadSettings::TooLarge, "the saved sync choice is not used");
        return None;
    }
    let unread = match serde_json::from_slice::<SavedSyncSettings>(&bytes) {
        Ok(saved) => match SyncChoice::parse(&saved.choice) {
            Some(choice) => return Some(choice),
            None => UnreadSettings::UnknownChoice,
        },
        Err(_) => UnreadSettings::NotJson,
    };
    tracing::warn!(kind = ?unread, "the saved sync choice is not used");
    None
}

/// Writes `choice` to `path`: to a temporary file next to it first, written
/// out and flushed to disk, then renamed over it, so a crash never leaves
/// half a file. When the write, the flush or the rename fails, the temporary
/// file is removed. On Unix the folder is flushed after the rename, so the
/// new name itself survives a crash.
fn write_sync_settings(path: &Path, choice: SyncChoice) -> std::io::Result<()> {
    use std::io::Write as _;
    let saved = SavedSyncSettings {
        choice: choice.as_str().to_owned(),
    };
    let json = serde_json::to_vec(&saved).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    let written = std::fs::File::create(&tmp).and_then(|mut file| {
        file.write_all(&json)?;
        file.sync_all()
    });
    if let Err(err) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        // Best effort: the error that matters is the write's.
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    sync_parent_dir(path);
    Ok(())
}

/// Flushes the folder holding `path` to disk (Unix: a rename is durable only
/// once its folder is). The new file is in place already, so a failure is
/// logged (by kind) rather than failing the save. Windows has no such step.
#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Err(err) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        tracing::warn!(kind = ?err.kind(), "flushing the settings folder failed");
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {}

/// `mail_sync_settings`: the background sync choice and what can be chosen.
fn sync_settings(host: &MailHost, _: NoArgs) -> Result<SyncSettingsView, CommandError> {
    // Like every mail command: nothing to choose without a running engine.
    host.mail()?;
    Ok(SyncSettingsView::of(
        host.sync_choice(),
        BACKGROUND_SYNC_INTERVAL,
    ))
}

/// `mail_set_sync_settings`: saves the choice (counted with mail changes).
async fn set_sync_settings(
    host: &MailHost,
    args: SyncSettingsArgs,
) -> Result<SyncSettingsView, CommandError> {
    // Like the getter and every mail command: nothing to change without a
    // running engine.
    host.mail()?;
    host.hit(|s| &mut s.actions, |p| p.actions)?;
    let choice = SyncChoice::from(args.request.choice);
    if !SyncChoice::offered(BACKGROUND_SYNC_INTERVAL)
        .iter()
        .any(|(c, _)| *c == choice)
    {
        return Err(CommandError::problem(
            "choice",
            "not_offered",
            "WeMailIt does not sync that often. Choose one of the offered choices.",
        ));
    }
    host.save_sync_choice(choice).await?;
    Ok(SyncSettingsView::of(choice, BACKGROUND_SYNC_INTERVAL))
}

/// `mail_sync_status`: whether a background sync runs, when the next is due,
/// and when a folder last synced.
async fn sync_status(host: &MailHost, _: NoArgs) -> Result<SyncStatusView, CommandError> {
    let mail = host.mail()?;
    let accounts = mail.accounts().await.map_err(|e| mail_error(&e))?;
    let mut last: Option<i64> = None;
    for account in &accounts {
        let folders = mail
            .list_folders(account.id)
            .await
            .map_err(|e| mail_error(&e))?;
        for at in folders.iter().filter_map(|f| f.last_synced_at) {
            last = Some(last.map_or(at, |l| l.max(at)));
        }
    }
    let marker = mail.change_marker().await.map_err(|e| mail_error(&e))?;
    let interval = host.sync_choice().interval(BACKGROUND_SYNC_INTERVAL);
    // Only a time in the future is answered, as on the server: a due time
    // that has passed (waiting for another sync to end) is left out.
    let (instant_now, now) = (tokio::time::Instant::now(), unix_now());
    let at = |instant: tokio::time::Instant| {
        wemailit_core::background::unix_if_future(instant, instant_now, now)
    };
    let (running, next, problems) = match host.background_status() {
        Some(board) => {
            let all = board.summary(|_| true);
            let next = interval.and(all.next).and_then(at);
            let mut entries = if interval.is_some() {
                board.select(|_| true)
            } else {
                Vec::new()
            };
            entries.sort_by_key(|(id, _)| id.0);
            let problems = entries
                .into_iter()
                .filter_map(|(id, s)| {
                    let problem = if s.password_refused {
                        SyncProblemCode::PasswordRefused
                    } else if s.failing {
                        SyncProblemCode::NotSynced
                    } else {
                        return None;
                    };
                    Some(SyncProblemView {
                        account_id: id.0.to_string(),
                        problem,
                        next_try_at: s.next.and_then(at),
                    })
                })
                .collect();
            (all.running, next, problems)
        }
        None => (false, None, Vec::new()),
    };
    Ok(SyncStatusView {
        running,
        next_sync_at: next,
        last_synced_at: last,
        interval_minutes: interval.and_then(|i| u32::try_from(i.as_secs() / 60).ok()),
        change_marker: marker.to_string(),
        problems,
    })
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

/// The local owner's folder with this id; anything else is "not found".
/// Checked before the request is looked at, as on the server.
pub(super) async fn own_folder(mail: &OwnerHandle, folder: i64) -> Result<FolderId, CommandError> {
    let folder = FolderId(id(folder)?);
    for account in mail.accounts().await.map_err(|e| mail_error(&e))? {
        let folders = mail
            .list_folders(account.id)
            .await
            .map_err(|e| mail_error(&e))?;
        if folders.iter().any(|f| f.id == folder) {
            return Ok(folder);
        }
    }
    Err(CommandError::not_found())
}

/// The selection of an action in `folder` (the server's `selection`).
pub(super) fn selection(
    folder: FolderId,
    message_ids: &[i64],
    conversation_ids: &[i64],
    max_messages: usize,
) -> Result<ActionSelection, CommandError> {
    let too_many = || {
        CommandError::problem(
            "messageIds",
            "too_many",
            &format!("Choose at most {max_messages} messages at once."),
        )
    };
    if message_ids.len() > MAX_ACTION_IDS || conversation_ids.len() > MAX_ACTION_IDS {
        return Err(too_many());
    }
    let messages = message_ids
        .iter()
        .map(|m| id(*m).map(MessageId))
        .collect::<Result<Vec<_>, _>>()?;
    let conversations = conversation_ids
        .iter()
        .map(|c| id(*c).map(ConversationId))
        .collect::<Result<Vec<_>, _>>()?;
    if messages.is_empty() && conversations.is_empty() {
        return Err(CommandError::problem(
            "messageIds",
            "required",
            "Choose at least one message or conversation.",
        ));
    }
    if messages.len() + conversations.len() > max_messages {
        return Err(too_many());
    }
    Ok(ActionSelection {
        folder,
        messages,
        conversations,
    })
}

/// Runs an engine action in a task of its own that holds `slot` and an
/// [`InFlightGuard`], so neither a closed window nor app exit cuts it off.
async fn run_action<F>(
    host: &MailHost,
    slot: Slot,
    action: F,
) -> Result<ActionReportView, CommandError>
where
    F: std::future::Future<Output = Result<wemailit_core::ActionReport, wemailit_core::MailError>>
        + Send
        + 'static,
{
    let guard = host.inner.in_flight.start();
    let task = tokio::spawn(async move {
        let _held = (slot, guard);
        action.await
    });
    match task.await {
        Ok(Ok(report)) => Ok(report.into()),
        Ok(Err(e)) => Err(action_error(&e)),
        Err(_) => Err(CommandError::internal()),
    }
}

impl MailHost {
    /// Counts one change towards the mail action window (the server's
    /// `count_action`), for commands of other modules.
    pub(super) fn hit_action(&self) -> Result<(), CommandError> {
        self.hit(|s| &mut s.actions, |p| p.actions)
    }
}

/// Puts a tag's keyword on the selected messages or takes it off, in an
/// action slot, like [`set_flags`] (the tag commands' `mail_tag_mail`).
pub(super) async fn run_keyword_action(
    host: &MailHost,
    selection: ActionSelection,
    change: wemailit_core::tags::KeywordChange,
) -> Result<ActionReportView, CommandError> {
    let mail = host.mail()?;
    let slot = host.slot(SlotKind::Action)?;
    run_action(host, slot, async move {
        mail.set_keyword(selection, change).await
    })
    .await
}

async fn set_flags(host: &MailHost, args: FlagsArgs) -> Result<ActionReportView, CommandError> {
    // Counted first, so probing ids costs from the same budget.
    host.hit(|s| &mut s.actions, |p| p.actions)?;
    let mail = host.mail()?;
    let folder = own_folder(&mail, args.folder_id).await?;
    let request = args.request;
    let max = host.engine()?.limits().max_action_messages;
    let selection = selection(folder, &request.message_ids, &request.conversation_ids, max)?;
    if request.seen.is_none() && request.flagged.is_none() {
        return Err(CommandError::problem(
            "seen",
            "required",
            "Say what to change: seen or flagged.",
        ));
    }
    let slot = host.slot(SlotKind::Action)?;
    let change = FlagChange {
        seen: request.seen,
        flagged: request.flagged,
    };
    run_action(host, slot, async move {
        mail.set_flags(selection, change).await
    })
    .await
}

async fn move_messages(host: &MailHost, args: MoveArgs) -> Result<ActionReportView, CommandError> {
    host.hit(|s| &mut s.actions, |p| p.actions)?;
    let mail = host.mail()?;
    let folder = own_folder(&mail, args.folder_id).await?;
    let request = args.request;
    let max = host.engine()?.limits().max_action_messages;
    let selection = selection(folder, &request.message_ids, &request.conversation_ids, max)?;
    let target = match (request.target, request.target_folder_id) {
        (Some(role), None) => match role {
            MoveRole::Inbox => MoveTarget::Inbox,
            MoveRole::Archive => MoveTarget::Archive,
            MoveRole::Trash => MoveTarget::Trash,
            MoveRole::Junk => MoveTarget::Junk,
        },
        (None, Some(target)) => MoveTarget::Folder(FolderId(id(target)?)),
        _ => {
            return Err(CommandError::problem(
                "target",
                "required",
                "Give either target or targetFolderId.",
            ))
        }
    };
    let slot = host.slot(SlotKind::Action)?;
    run_action(host, slot, async move {
        mail.move_messages(selection, target).await
    })
    .await
}

// ---------------------------------------------------------------------------
// Sending
// ---------------------------------------------------------------------------

impl MailHost {
    fn record_sent_copy(&self, account: AccountId, key: &str, copy: Recorded) {
        self.inner
            .lock_copies()
            .insert((account.0, key.to_owned()), copy, unix_now());
    }

    fn recorded_sent_copy(&self, account: AccountId, key: &str) -> Option<Recorded> {
        self.inner
            .lock_copies()
            .get(&(account.0, key.to_owned()), unix_now())
    }

    /// Checks that one more message to `recipients` recipients fits, without
    /// counting it.
    pub(super) fn check_send_budget(&self, recipients: u32) -> Result<(), CommandError> {
        let policy = self.inner.policy;
        let mut state = self.inner.lock_state();
        let now = Instant::now();
        state
            .sends
            .check(policy.sends, 1, now)
            .and_then(|()| {
                state
                    .send_recipients
                    .check(policy.send_recipients, recipients, now)
            })
            .map_err(CommandError::rate_limited)
    }

    /// Counts a message that went out (or whose outcome is unknown).
    pub(super) fn count_send(&self, recipients: u32) {
        let policy = self.inner.policy;
        let mut state = self.inner.lock_state();
        let now = Instant::now();
        state.sends.add(policy.sends, 1, now);
        state
            .send_recipients
            .add(policy.send_recipients, recipients, now);
    }
}

/// What a finished send hands back to the command.
type Sent = (
    wemailit_core::SendReport,
    bool,
    tokio::sync::oneshot::Receiver<SentCopyView>,
);

/// Sends in a task of its own (see the module docs), then waits up to the
/// policy's `sent_copy_wait` for the Sent copy. Kept in one piece so the order of
/// the checks reads as on the server.
#[allow(clippy::too_many_lines)]
async fn send(host: &MailHost, args: SendArgs) -> Result<SendResultView, CommandError> {
    let account_id = AccountId(id(args.account_id)?);
    let mail = host.mail()?;
    let account = mail
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or_else(CommandError::not_found)?;
    let slot = host.slot(SlotKind::Send)?;
    let limits = host.engine()?.limits().clone();
    let link = args.request.link.as_ref().map(|l| (l.kind, l.message_id));
    let Prepared {
        key,
        mut draft,
        recipients: places,
    } = prepare(args.request, &account, &limits)?;
    let recipients = u32::try_from(places.len()).unwrap_or(u32::MAX);
    // The key first, as on the server: a repeat of a send answered here or
    // recorded by the engine answers from that record (the engine never sends
    // it again), so it is neither refused by the rate limits nor by a link or
    // an original that changed meanwhile: a retry after a lost answer always
    // learns the outcome.
    let known = host.recorded_sent_copy(account_id, key.as_str()).is_some()
        || mail
            .send_key_recorded(account_id, key.clone())
            .await
            .map_err(|e| mail_error(&e))?;
    if !known {
        // Before the link and before the engine touches the original of a
        // forward.
        host.check_send_budget(recipients)?;
    }
    if let Some((kind, raw)) = link {
        let message = MessageId(raw);
        if raw <= 0 {
            return Err(link_not_found());
        }
        if !known {
            match mail.message(message).await {
                Ok(m) if m.account_id == account_id => {}
                Ok(_) => return Err(link_not_found()),
                Err(e) if e.code == MailCode::NotFound => return Err(link_not_found()),
                Err(e) => return Err(mail_error(&e)),
            }
        }
        draft.link = Some(match kind {
            DraftLinkKind::Reply => DraftLink::Reply(message),
            DraftLinkKind::Forward => DraftLink::Forward(message),
        });
    }
    let has_link = (draft.link.is_some(), draft.saved_copy.is_some());
    let task_host = host.clone();
    let guard = host.inner.in_flight.start();
    let task: tokio::task::JoinHandle<Result<Sent, wemailit_core::MailError>> =
        tokio::spawn(async move {
            let _slot = slot;
            let key_text = key.as_str().to_owned();
            match mail.send_message(account_id, draft, Some(key)).await {
                Ok(outcome) => {
                    let replayed = outcome.replayed;
                    if !replayed {
                        task_host.count_send(recipients);
                        task_host.record_sent_copy(
                            account_id,
                            &key_text,
                            Recorded::Copy(SentCopyView::status(SentCopyStatus::Pending)),
                        );
                    }
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    // The Sent copy is saved in the background; the guard keeps
                    // the app from exiting until it is.
                    tokio::spawn(async move {
                        let _guard: InFlightGuard = guard;
                        let (copy, draft) = outcome.sent_copy.into_parts();
                        let mut copy = SentCopyView::of(&copy.outcome().await);
                        if let Some(draft) = draft {
                            // Decided right after the Sent copy (as on the
                            // server).
                            copy.draft_removal = Some(draft.outcome().await.into());
                        }
                        let recorded = task_host
                            .recorded_sent_copy(account_id, &key_text)
                            .and_then(Recorded::copy);
                        let view = match recorded {
                            // A repeat learns nothing new about a copy recorded here.
                            Some(v) if replayed && copy.status == SentCopyStatus::Unknown => v,
                            _ => {
                                task_host.record_sent_copy(
                                    account_id,
                                    &key_text,
                                    Recorded::Copy(copy.clone()),
                                );
                                copy
                            }
                        };
                        let _ = tx.send(view);
                    });
                    Ok((outcome.report, replayed, rx))
                }
                Err(err) => {
                    if err.code == MailCode::OutcomeUnknown {
                        if !known {
                            task_host.count_send(recipients);
                        }
                        task_host.record_sent_copy(
                            account_id,
                            &key_text,
                            Recorded::SendOutcomeUnknown,
                        );
                    }
                    drop(guard);
                    Err(err)
                }
            }
        });
    let (report, replayed, rx) = match task.await {
        Ok(Ok(sent)) => sent,
        Ok(Err(err)) => return Err(send_error(&err, &places, has_link, &limits)),
        Err(_) => return Err(CommandError::internal()),
    };
    let sent_copy = match tokio::time::timeout(host.inner.policy.sent_copy_wait, rx).await {
        Ok(Ok(view)) => view,
        _ => SentCopyView::status(SentCopyStatus::Pending),
    };
    Ok(SendResultView {
        message_id: report.message_id,
        accepted: report.accepted,
        rejected: report
            .rejected
            .into_iter()
            .map(|r| RejectedRecipientView {
                address: r.address,
                code: r.code,
                reason: r.reason,
            })
            .collect(),
        sent_copy,
        replayed,
    })
}

async fn sent_copy(host: &MailHost, args: SentCopyArgs) -> Result<SentCopyView, CommandError> {
    let account = AccountId(id(args.account_id)?);
    if !host
        .mail()?
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .iter()
        .any(|a| a.id == account)
    {
        return Err(CommandError::not_found());
    }
    match host.recorded_sent_copy(account, &args.idempotency_key) {
        Some(Recorded::Copy(view)) => Ok(view),
        _ => Err(CommandError::not_found()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_sync_never_records_cannot_connect_nor_removes_a_password() {
        use wemailit_core::{AuthDetail, ErrorCode, MailError};
        let error = |code: ErrorCode, auth: Option<AuthDetail>| MailError {
            retry_after: None,
            picture: None,
            code,
            message: "x".to_owned(),
            field: None,
            rejected: Vec::new(),
            auth,
            forward: Vec::new(),
        };
        let offline = error(ErrorCode::ConnectionFailed, None);
        let slow = error(ErrorCode::Timeout, None);
        for e in [&offline, &slow] {
            assert_eq!(
                to_record(Err(e), SyncMode::Manual),
                Some((AccountStatus::CannotConnect, false))
            );
            assert_eq!(to_record(Err(e), SyncMode::Background), None);
        }
        for mode in [SyncMode::Manual, SyncMode::Background] {
            assert_eq!(
                to_record(Ok(()), mode),
                Some((AccountStatus::Connected, false))
            );
            let refused = error(
                ErrorCode::AuthenticationFailed,
                Some(AuthDetail::CredentialsRefused),
            );
            // Removed only by a Sync the person pressed (or joined).
            assert_eq!(
                to_record(Err(&refused), mode),
                Some((AccountStatus::PasswordNeeded, mode == SyncMode::Manual))
            );
            let plain_no = error(ErrorCode::AuthenticationFailed, None);
            assert_eq!(
                to_record(Err(&plain_no), mode),
                Some((AccountStatus::PasswordNeeded, false))
            );
            let busy = error(ErrorCode::Busy, None);
            assert_eq!(to_record(Err(&busy), mode), None);
        }
    }

    #[test]
    fn json_size_counts_strings_and_stops_early() {
        let v = serde_json::json!({ "a": "x".repeat(100), "b": [1, 2, 3] });
        let size = json_size(&v, usize::MAX);
        assert!(size > 100 && size < 200, "{size}");
        let big = serde_json::json!(vec!["y".repeat(1000); 1000]);
        assert!(json_size(&big, 10_000) <= 10_000 + 1002);
    }

    #[test]
    fn ids_must_be_positive() {
        assert_eq!(id(1).unwrap(), 1);
        assert_eq!(id(0).unwrap_err(), CommandError::not_found());
        assert_eq!(id(-5).unwrap_err(), CommandError::not_found());
    }

    #[test]
    fn selections_are_checked_like_the_server() {
        let folder = FolderId(1);
        assert!(selection(folder, &[], &[], 10).is_err());
        assert_eq!(
            selection(folder, &[0], &[], 10).unwrap_err(),
            CommandError::not_found()
        );
        let too_many = selection(folder, &[1; 11], &[], 10).unwrap_err();
        assert_eq!(too_many.fields.unwrap()[0].code, "too_many");
        let over_cap = vec![1; MAX_ACTION_IDS + 1];
        assert!(selection(folder, &over_cap, &[], 10_000).is_err());
        let ok = selection(folder, &[1, 2], &[3], 10).unwrap();
        assert_eq!(ok.messages, vec![MessageId(1), MessageId(2)]);
        assert_eq!(ok.conversations, vec![ConversationId(3)]);
    }

    #[tokio::test]
    async fn without_an_engine_every_command_is_internal_and_unknown_names_not_found() {
        let host = MailHost::new(None);
        for name in MAIL_COMMANDS {
            let err = dispatch(&host, name, serde_json::json!({}))
                .await
                .unwrap_err();
            assert!(
                err == CommandError::engine_not_running() || err == CommandError::invalid_body(),
                "{name}: {err:?}"
            );
        }
        let err = dispatch(&host, "mail_drop_tables", serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(err, CommandError::not_found());
    }

    #[tokio::test]
    async fn without_an_engine_the_sync_choice_is_not_changed_nor_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SYNC_SETTINGS_FILE);
        let host = MailHost::new(None);
        host.set_settings_file(file.clone());
        let err = dispatch(
            &host,
            "mail_set_sync_settings",
            serde_json::json!({ "request": { "choice": "every30" } }),
        )
        .await
        .unwrap_err();
        assert_eq!(err, CommandError::engine_not_running());
        assert_eq!(host.sync_choice(), SyncChoice::Every5);
        assert!(!file.exists());
    }

    /// Saves that overlap end with the file and the choice in use agreeing,
    /// and leave no temporary file behind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn overlapping_saves_leave_the_file_and_the_choice_in_use_agreeing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SYNC_SETTINGS_FILE);
        let host = MailHost::new(None);
        host.set_settings_file(file.clone());
        for _ in 0..20 {
            let saves: Vec<_> = [
                SyncChoice::Every15,
                SyncChoice::Every30,
                SyncChoice::Manual,
                SyncChoice::Every5,
            ]
            .into_iter()
            .map(|choice| {
                let host = host.clone();
                tokio::spawn(async move { host.save_sync_choice(choice).await })
            })
            .collect();
            for save in saves {
                save.await.unwrap().unwrap();
            }
            assert_eq!(read_sync_settings(&file), Some(host.sync_choice()));
            assert!(!file.with_extension("json.tmp").exists());
        }
    }

    #[test]
    fn a_settings_file_that_is_too_large_damaged_or_unknown_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SYNC_SETTINGS_FILE);
        assert_eq!(read_sync_settings(&file), None, "missing");
        write_sync_settings(&file, SyncChoice::Every30).unwrap();
        assert_eq!(read_sync_settings(&file), Some(SyncChoice::Every30));
        // Exactly the most allowed: read.
        let mut most = br#"{"choice":"every15"}"#.to_vec();
        most.resize(usize::try_from(MAX_SYNC_SETTINGS_BYTES).unwrap(), b' ');
        std::fs::write(&file, &most).unwrap();
        assert_eq!(read_sync_settings(&file), Some(SyncChoice::Every15));
        // One byte more: refused (at most that many bytes are read).
        let mut large = most;
        large.push(b' ');
        std::fs::write(&file, &large).unwrap();
        assert_eq!(read_sync_settings(&file), None);
        std::fs::write(&file, b"not json").unwrap();
        assert_eq!(read_sync_settings(&file), None);
        std::fs::write(&file, br#"{"choice":"every1"}"#).unwrap();
        assert_eq!(read_sync_settings(&file), None);
    }

    /// A save that fails (here the rename: a folder holds the file's name)
    /// leaves no temporary file behind.
    #[test]
    fn a_failed_save_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SYNC_SETTINGS_FILE);
        std::fs::create_dir(&file).unwrap();
        std::fs::write(file.join("keep"), b"x").unwrap();
        assert!(write_sync_settings(&file, SyncChoice::Every30).is_err());
        assert!(!file.with_extension("json.tmp").exists());
        // Saved normally afterwards, nothing is left over either.
        let file = dir.path().join("other.json");
        write_sync_settings(&file, SyncChoice::Every30).unwrap();
        assert_eq!(read_sync_settings(&file), Some(SyncChoice::Every30));
        assert!(!file.with_extension("json.tmp").exists());
    }
}
