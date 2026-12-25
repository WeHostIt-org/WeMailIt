//! # wemailit-core
//!
//! The WeMailIt mail engine. The same library is used in two places:
//!
//! - embedded in the Tauri desktop app (`apps/desktop/src-tauri`), and
//! - wrapped by the HTTP server (`crates/wemailit-server`) that backs the web client.
//!
//! What it does today:
//!
//! - keeps a local mail store on SQLite (accounts, folders with IMAP sync state,
//!   message metadata, conversations, cached bodies),
//! - synchronises it with IMAP servers over TLS or STARTTLS (CONDSTORE/QRESYNC when
//!   available, a full-flag fallback otherwise),
//! - groups messages into conversations,
//! - downloads and decodes message bodies on demand,
//! - composes messages and sends them over SMTP submission, then stores a copy in
//!   the Sent folder.
//!
//! Front-ends hold an [`Engine`] and run mail operations through the owner-scoped
//! [`OwnerHandle`] from [`Engine::for_owner`]; operations return the client-safe
//! [`MailError`]. See [`protocols`] for what is planned.
//!
//! ## Modules
//!
//! - [`owner`]: [`OwnerId`], who an account belongs to.
//! - [`net`]: the [`ConnectPolicy`] for outbound mail-server connections.
//! - [`config`]: account connection settings (no credentials).
//! - [`model`]: the data types the engine returns.
//! - [`compose`]: [`Draft`], the message to send, and how it becomes MIME.
//! - [`secret`]: [`Secret`] and the [`SecretStore`] trait for passwords.
//! - [`thread`]: threading rules.
//! - [`file_name`]: safe names for attachments that are saved.
//! - [`background`]: when accounts sync by themselves (background sync),
//!   shared by the server and the desktop app.
//! - [`watch`]: new mail arrives promptly: the Inbox watched with IMAP IDLE,
//!   which makes the account's background sync due.
//! - [`frame_document`]: the document and headers of the reading pane's mail
//!   frame, shared by the server and the desktop app.
//! - [`sieve`]: mail filter rules and WeMailIt's Sieve scripts (writer and
//!   reader).
//! - [`signatures`]: signatures and templates: limits, cleaning and picture
//!   checks ([`OwnerHandle::signature_list`], [`OwnerHandle::template_list`]).
//! - [`managesieve`]: the ManageSieve client that stores those scripts on
//!   the mail server.
//! - [`filters`]: the Filters page's service over both
//!   ([`OwnerHandle::filters`], [`OwnerHandle::save_filters`]).
//! - `store` (private): the SQLite store. All SQL lives there.
//! - `imap` (private): the IMAP client.
//! - `smtp` (private): the SMTP submission client.
//! - `tls` (private): TLS configuration shared by IMAP and SMTP.
//! - `sync` (private): the folder sync algorithm.
//! - `mime` (private): MIME parsing with `mail-parser`.
//! - `html` (private): the allow-list HTML sanitiser for displaying mail
//!   ([`OwnerHandle::render_html`]).
//! - [`remote_images`]: Load Images, the fetcher of a message's remote
//!   pictures ([`OwnerHandle::load_remote_images`]).
//! - [`save_all`]: Save All for a message's attachments: which are listed,
//!   their names and the ZIP's files ([`OwnerHandle::attachments_archive`]).
//! - [`dav`]: the shared base of calendars and contacts: the HTTPS `WebDAV`
//!   client, discovery on the account's own mail host, sync and the stored
//!   copy ([`OwnerHandle::discover_dav`], [`OwnerHandle::sync_dav_collection`]).
//! - [`detect`]: Detect Settings for a Mailcow server, without credentials
//!   ([`Engine::detect_mailcow`]).
//! - [`autoconfig`]: account setup from an email address: the settings the
//!   mail domain publishes, as a suggestion
//!   ([`OwnerHandle::lookup_mail_settings`]).
//! - [`link_http`]: the HTTPS client a linked desktop app uses to talk to its
//!   WeMailIt server (`docs/desktop-link.md`), over the same verified TLS and
//!   connect policy.

pub mod autoconfig;
pub mod background;
pub mod calendar;
pub mod calendar_feed;
pub mod compose;
pub mod config;
pub mod contacts;
pub mod dav;
pub mod detect;
pub mod engine;
pub mod error;
pub mod file_name;
pub mod filter_apply;
pub mod filters;
mod frame_dark;
pub mod frame_document;
mod html;
mod html_cache;
pub mod html_worker;
mod imap;
pub mod later;
pub mod link_http;
pub mod managesieve;
mod mime;
pub mod model;
pub mod net;
mod nul_text;
pub mod owner;
pub mod pictures;
pub mod protocols;
pub mod remote_images;
pub mod save_all;
mod search;
pub mod secret;
pub mod sieve;
pub mod signatures;
mod smtp;
mod store;
mod sync;
pub mod tags;
pub mod thread;
mod tls;
pub mod vacation;
pub mod watch;

pub use autoconfig::{
    lookup_domain, HostAddresses, HostCheck, HostPlace, MailSettingsLookup, SettingsSource,
    SourceProblem, SourceTried, SuggestedSettings,
};
pub use compose::pictures::{
    new_content_id_ok, picture_answer, picture_refusal, read_picture_inputs, KeptPicture,
    OutgoingPicture, PictureInput, PictureInputs, PictureProblem, MAX_PICTURES_IN_TEXT,
    MAX_PICTURE_BYTES,
};
pub use compose::{
    check_forward_attachments, duplicate_places, forward_not_found, forward_refusal, forwardable,
    kept_files_refusal, message_over_limit, Draft, DraftLink, ForwardProblem, ForwardRefusal,
    OutgoingAttachment, SendFieldError, MESSAGE_TOO_LARGE,
};
pub use config::{AccountConfig, FilterServer, ServerEndpoint, TransportSecurity};
pub use dav::{
    DavCollection, DavDiscovery, DavItem, DavKind, DavStorageLimit, DavSync, DavSyncMethod,
    DavSyncReport, DavTried, DavTriedReason, DavUnavailable,
};
pub use detect::{Detection, Finding, MailcowServices, MAX_RUNNING_DETECTIONS};
pub use engine::{
    is_lookup_limit, same_host, ChoiceOutcome, DraftChoice, DraftChosen, DraftKeep, DraftNote,
    DraftRemoval, DraftRemovalHandle, DraftSaved, DraftsFolder, DraftsFolderChoice, Engine,
    EngineInfo, EngineLimits, EngineOptions, IdempotencyKey, MailServer, OldCopy, OpenedDraft,
    OpenedLink, OpenedLinkKind, OwnerHandle, PublicOnlyHold, SavedToSent, SendOutcome,
    SentCopyHandle, ServerCheckFailure, ServerUpdate, StoreLocation, TestHooks, TrashedCopy,
    VerifyFailure, VerifyFailureKind, LARGE_DRAFT, LARGE_DRAFT_INTERVAL,
    MANUAL_LARGE_DRAFT_INTERVAL, PERSON_LOOKUPS, PERSON_LOOKUP_WINDOW,
    SERVER_SEARCH_DEFAULT_RESULTS, SERVER_SEARCH_FOLDERS, SERVER_SEARCH_FOLDER_TIME,
    SERVER_SEARCH_MAX_RESULTS, SERVER_SEARCH_TIME,
};
pub use engine::{ScheduledSaved, SnoozedFolder, LATE_FIRST_TRY_SECS};
pub use store::later::DueItem;

// The `test-support` feature exists for other crates' tests only (it is enabled
// from `[dev-dependencies]`). Refuse to build it optimised, so no release binary
// can ever contain the fake server or the test trust roots.
#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!(
    "the `test-support` feature of wemailit-core is for tests only and must not be \
     enabled in a release build"
);

#[cfg(feature = "test-support")]
pub mod testing;

/// `Some(marker)` when this crate was built with the `test-support` feature
/// (test hooks such as trusting a fixed certificate are compiled in), `None`
/// otherwise. A host binary refuses to run when it is `Some`, whatever the build
/// profile, and prints the marker in its refusal (the server's `refuse_test_build`,
/// the desktop app's `build_guard`): code `main` runs then uses the text, so it
/// is in every executable built with this feature, optimised or not. The marker
/// text exists only in such builds, so CI can check that a
/// release binary does not contain it.
#[cfg(feature = "test-support")]
pub const TEST_SUPPORT: Option<&str> = Some("WEMAILIT-TEST-SUPPORT-BUILD-7c1e");

/// `Some(marker)` when this crate was built with the `test-support` feature
/// (test hooks such as trusting a fixed certificate are compiled in), `None`
/// otherwise. A host binary refuses to run when it is `Some`, whatever the build
/// profile, and prints the marker in its refusal (the server's `refuse_test_build`,
/// the desktop app's `build_guard`): code `main` runs then uses the text, so it
/// is in every executable built with this feature, optimised or not. The marker
/// text exists only in such builds, so CI can check that a
/// release binary does not contain it.
#[cfg(not(feature = "test-support"))]
pub const TEST_SUPPORT: Option<&str> = None;
pub use error::{
    AuthDetail, ConnectProblem, Error, ErrorCode, MailError, Result, TlsProblem,
    DRAFTS_FOLDER_FIELD, DRAFT_MANUAL_PACE_FIELD, DRAFT_PACE_FIELD, KEPT_FILES_FIELD,
    MAILBOX_FULL_FIELD, PICTURES_FIELD, SAVED_COPY_FIELD, SCHEDULED_SENDING_FIELD,
};
pub use html::{is_plain_link_host, HtmlProblem, RemoteSource, SafeHtml, MAX_HREF_BYTES};
pub use html_worker::{html_worker_main, HtmlInput, HtmlWorker, WorkerCommand};
pub use model::{
    Account, AccountId, AccountSyncReport, ActionOutcome, ActionReport, ActionResult,
    ActionSelection, Attachment, AttachmentContent, CalendarEventId, Conversation, ConversationId,
    ConversationPage, ConversationSummary, DavCollectionId, DavItemId, DraftEntry, DraftSentState,
    EmailAddress, FlagChange, FlagState, Folder, FolderFailure, FolderId, FolderRole,
    FolderSyncReport, HtmlOutcome, HtmlStatus, KeywordFilter, MessageBody, MessageFlags,
    MessageHtml, MessageId, MessageSummary, MoveTarget, Paging, RecordedSyncOutcome,
    RejectedRecipient, SavedSearch, SavedSearchChange, SavedSearchQuery, SavedSearchRefusal,
    SavedSearchScope, SearchControl, SearchFilters, SearchPage, SearchQuery, SearchResult,
    SearchSort, SearchedAccount, SendReport, SentCopy, ServerFolderOutcome, ServerSearch,
    ServerSearchField, ServerSearchFolder, ServerSearchHit, ServerSearchResults, SyncOutcome,
    SyncStrategy, MAX_SAVED_SEARCHES, MAX_SAVED_SEARCH_NAME_CHARS, MAX_SAVED_SEARCH_QUERY_BYTES,
    MAX_SAVED_SEARCH_ROWS, SEARCH_MAX_FILTER_FOLDERS, SEARCH_MAX_KEYWORDS, SEARCH_MAX_RESULTS,
};
pub use net::{is_cloud_metadata, ConnectPolicy, PictureDenyList, STANDARD_MAIL_PORTS};
pub use owner::OwnerId;
pub use remote_images::{PictureFailure, RemoteImagesReport};
pub use search::parse_search_day;
pub use secret::{MemorySecretStore, Secret, SecretKey, SecretKind, SecretStore};
#[cfg(feature = "postgres")]
pub use store::import_desc as mail_import;
#[cfg(feature = "postgres")]
pub use store::{DEFAULT_MAIL_SCHEMA, MAIL_IDLE_IN_TRANSACTION_TIMEOUT, MAIL_LOCK_TIMEOUT};
#[cfg(feature = "postgres")]
pub use wemailit_sql::PgConfig;

pub(crate) use engine::Db;

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod action_tests;
#[cfg(test)]
mod drafts_tests;
#[cfg(test)]
mod filter_apply_tests;
#[cfg(test)]
mod filter_tests;
#[cfg(test)]
mod later_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod owner_tests;
#[cfg(test)]
mod pictures_writing_tests;
#[cfg(test)]
mod send_tests;
#[cfg(test)]
mod server_search_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vacation_tests;
#[cfg(test)]
mod watch_engine_tests;

/// The engine's crate version, as recorded in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The product name shown to users.
pub const PRODUCT_NAME: &str = "WeMailIt";
