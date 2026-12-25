//! The engine handle that front-ends (desktop shell, HTTP server) hold on to, and
//! the owner-scoped [`OwnerHandle`] through which all mail operations run.
//!
//! ## Owners
//!
//! Every account belongs to one [`OwnerId`]. [`Engine::for_owner`] returns an
//! [`OwnerHandle`], the **only** public way to reach accounts, folders,
//! conversations, messages, bodies, sync and sending. Every store lookup made
//! through it is constrained to its owner in the SQL itself (accounts are joined
//! on `owner`), so an id of another owner behaves exactly like an id that does not
//! exist: the same [`ErrorCode::NotFound`], returned by the same single lookup
//! before any lock, gate, secret or connection is touched.
//!
//! Operations return [`MailError`], the client-safe error; the detailed internal
//! [`Error`] is logged with the owner and the operation.
//!
//! ## Account lifecycle
//!
//! Every operation that uses an account's credentials or writes its data goes
//! through the account's *gate*:
//!
//! - It holds the gate's lifecycle lock **shared**, and re-reads the account from
//!   the store after taking it, so it never acts on a stale snapshot. Syncs and the
//!   Sent-folder save also hold the gate's sync lock (one at a time per account; a
//!   second sync request is refused as busy instead of queuing).
//! - [`OwnerHandle::remove_account`] first signals removal, which ends every
//!   interruptible operation of the account at its next await point (queued ones
//!   included), then takes the lifecycle lock **exclusively**, deletes the
//!   account's secrets, then its data, and drops the gate.
//! - [`OwnerHandle::add_account`] takes the new account's lifecycle lock
//!   **exclusively** before the account is committed and keeps it until the
//!   password is stored, or the account removed again after a failure: an
//!   operation started as soon as the account is listed waits for the password
//!   instead of finding none. This part runs in a task of its own, so a caller
//!   that goes away cannot cut it short.
//! - Ids are never reused (the store uses `AUTOINCREMENT`), so nothing that still
//!   holds an old id can reach a newer account, and a write that lands after a
//!   removal fails on the store's foreign keys.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch, OwnedMutexGuard, OwnedRwLockReadGuard, RwLock, Semaphore};
use tokio::time::Instant;

use crate::compose::{
    compose_with, CalendarPart, ComposeEnv, Composed, Draft, DraftLink, OutgoingAttachment,
    Threading,
};
use crate::config::{AccountConfig, ServerEndpoint};
use crate::error::{Error, ErrorCode, MailError, Result};
use crate::html::{HtmlLimits, HtmlProblem};
use crate::html_cache::{HtmlCache, Remembered};
use crate::html_worker::HtmlWorker;
use crate::imap::conn::MAX_RESPONSE;
use crate::imap::session::{too_many_folders, Changed, Connector, Session, StoreFlag};
use crate::mime::{
    extract_attachment, parse_message, prepare_html, sanitized_html, HtmlPrepared, ParsedMessage,
};
mod actions;
use actions::{check, timed_out};
mod calendar;
pub(crate) use calendar::viewer_zone as calendar_viewer_zone;
mod calendar_export;
mod calendar_freebusy;
mod calendar_import;
pub(crate) mod calendar_meeting;
mod calendar_search;
pub(crate) mod calendar_subscribe;
mod calendar_transfer;
mod calendar_write;
mod contacts;
mod contacts_lists;
mod contacts_merge;
mod contacts_write;
mod dav;
mod drafts;
mod inbox_watch;
mod later;
mod mail_settings;
pub use mail_settings::{is_lookup_limit, PERSON_LOOKUPS, PERSON_LOOKUP_WINDOW};
mod pictures;
mod saved_searches;
mod server_search;
mod signatures;
mod tag_list;
mod tags;
pub use drafts::{
    ChoiceOutcome, DraftChoice, DraftChosen, DraftKeep, DraftNote, DraftRemoval, DraftSaved,
    DraftsFolder, DraftsFolderChoice, OldCopy, OpenedDraft, OpenedLink, OpenedLinkKind,
    SavedToSent, TrashedCopy, LARGE_DRAFT, LARGE_DRAFT_INTERVAL, MANUAL_LARGE_DRAFT_INTERVAL,
};
pub use later::{ScheduledSaved, SnoozedFolder, LATE_FIRST_TRY_SECS};
#[cfg(test)]
pub(crate) use server_search::{
    ServerSearchCaps, HIT_ADDRESSES, HIT_ADDRESS_CHARS, HIT_SNIPPET_CHARS, HIT_SUBJECT_CHARS,
};
pub use server_search::{
    SERVER_SEARCH_DEFAULT_RESULTS, SERVER_SEARCH_FOLDERS, SERVER_SEARCH_FOLDER_TIME,
    SERVER_SEARCH_MAX_RESULTS, SERVER_SEARCH_TIME,
};

use crate::model::{
    Account, AccountId, AccountSyncReport, ActionReport, ActionSelection, AttachmentContent,
    CalendarEventId, Conversation, ConversationId, ConversationPage, DavCollectionId, DavItemId,
    DraftSentState, EmailAddress, FlagChange, Folder, FolderFailure, FolderId, FolderRole,
    FolderSyncReport, HtmlOutcome, HtmlStatus, MessageBody, MessageFlags, MessageHtml, MessageId,
    MessageSummary, MoveTarget, Paging, RecordedSyncOutcome, SearchPage, SearchQuery, SendReport,
    SentCopy, ServerSearch, ServerSearchResults, SyncOutcome, FORWARDED_KEYWORD,
};
use crate::net::{ConnectPolicy, ConnectionLimiter, Dialer};
use crate::owner::OwnerId;
use crate::search;
use crate::secret::{MemorySecretStore, Secret, SecretKey, SecretKind, SecretStore};
use crate::smtp::client::SmtpConnector;
use crate::store::{MessageLocation, RemoteFolder, SendKeyState, Store, StoreSearch, MAX_FOLDERS};
use crate::sync::{sync_folder, SyncBudget};
use crate::thread::ThreadScope;

/// The internal owner [`Engine::verify_login`] counts its connections under. Hosts
/// must not use it for a real owner (the server's owners are `user:…`).
const VERIFY_OWNER: &str = "engine:verify-login";

/// Static information about the running engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineInfo {
    /// Product name, e.g. `WeMailIt`.
    pub name: &'static str,
    /// Engine version (the `wemailit-core` crate version).
    pub version: &'static str,
}

/// How far a failed [`Engine::verify_login_within`] got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerifyFailureKind {
    /// Failed before the password was sent: invalid input, no free connection,
    /// name resolution, connecting, TLS or the greeting. The password was not
    /// tried.
    BeforeCredentials,
    /// The server rejected the login or password.
    Rejected,
    /// The server answered that it cannot check passwords right now (for example
    /// `NO [UNAVAILABLE]`): the password was not tried.
    Unavailable,
    /// The password was sent but no clear answer came (timeout, broken
    /// connection, unexpected reply): the server may have checked it.
    NoAnswer,
}

impl VerifyFailureKind {
    /// A short name for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeCredentials => "before_credentials",
            Self::Rejected => "rejected",
            Self::Unavailable => "unavailable",
            Self::NoAnswer => "no_answer",
        }
    }

    /// Whether the password may have been checked by the server, so the attempt
    /// counts as a guess.
    pub fn may_have_been_checked(self) -> bool {
        matches!(self, Self::Rejected | Self::NoAnswer)
    }
}

/// A failed [`Engine::verify_login_within`].
#[derive(Debug, Clone)]
pub struct VerifyFailure {
    /// The client-safe error.
    pub error: MailError,
    /// How far the check got.
    pub kind: VerifyFailureKind,
}

impl VerifyFailure {
    /// How far a failed check got: `sent` says whether the password may have
    /// reached the server.
    fn of(err: &Error, sent: bool) -> VerifyFailureKind {
        match err {
            Error::AuthenticationFailed(_) | Error::CredentialsRefused(_) => {
                VerifyFailureKind::Rejected
            }
            _ if !sent => VerifyFailureKind::BeforeCredentials,
            Error::AuthUnavailable(_) => VerifyFailureKind::Unavailable,
            _ => VerifyFailureKind::NoAnswer,
        }
    }
}

/// One of an account's two mail servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MailServer {
    /// The incoming (IMAP) server.
    Imap,
    /// The outgoing (SMTP submission) server.
    Smtp,
}

impl MailServer {
    /// A short name for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Smtp => "smtp",
        }
    }
}

/// A check of [`OwnerHandle::update_servers`] that failed: which server, and
/// how far the check got.
#[derive(Debug, Clone)]
pub struct ServerCheckFailure {
    /// The server whose check failed.
    pub server: MailServer,
    /// The client-safe error and how far the check got.
    pub failure: VerifyFailure,
}

/// What [`OwnerHandle::update_servers`] did.
#[derive(Debug, Clone)]
pub enum ServerUpdate {
    /// Both checks worked and the new settings are saved.
    Saved {
        /// The account with its new settings.
        account: Account,
        /// Whether the downloaded mail was removed (the IMAP host changed).
        mail_removed: bool,
    },
    /// A check failed: nothing was changed.
    CheckFailed(ServerCheckFailure),
}

/// Where the local mail store lives.
// Made once per engine; the PostgreSQL settings are kept inline so the
// server builds it without a box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum StoreLocation {
    /// A SQLite database file (created if missing).
    File(PathBuf),
    /// A private in-memory database, lost when the engine is dropped.
    InMemory,
    /// A schema of a PostgreSQL database (feature `postgres`; the server).
    /// The configuration must name the schema
    /// ([`wemailit_sql::PgConfig::with_schema`], usually
    /// [`crate::DEFAULT_MAIL_SCHEMA`]); it is created and migrated when the
    /// store opens. One engine at a time may use a schema.
    #[cfg(feature = "postgres")]
    Postgres(wemailit_sql::PgConfig),
}

impl PartialEq for StoreLocation {
    /// A PostgreSQL location compares by its redacted form (server, database,
    /// user, schema; never the password).
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) => a == b,
            (Self::InMemory, Self::InMemory) => true,
            #[cfg(feature = "postgres")]
            (Self::Postgres(a), Self::Postgres(b)) => {
                a.redacted() == b.redacted() && a.schema() == b.schema()
            }
            _ => false,
        }
    }
}

impl Eq for StoreLocation {}

/// Resource and fairness limits of an engine. The defaults suit a server shared by
/// many users; the desktop app may raise them. Start from
/// [`EngineLimits::default`] and change fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EngineLimits {
    /// Largest message [`OwnerHandle::fetch_body`] downloads, in bytes (at most
    /// 256 MiB). Default: 64 MiB.
    pub max_body_size: usize,
    /// Body downloads running at once in the whole engine. Default: 16.
    pub max_body_fetches: usize,
    /// Body downloads running at once per account. Default: 2.
    pub max_body_fetches_per_account: usize,
    /// Bytes of downloaded bodies cached per account; the least recently used are
    /// evicted beyond it. Default: 512 MiB.
    pub body_cache_per_account: u64,
    /// Largest attachment [`OwnerHandle::fetch_attachment`] hands out, decoded, in
    /// bytes (at most 256 MiB). The whole message must also be within
    /// `max_body_size`, transfer encoding included (base64 adds a third), so the
    /// default fits a base64 attachment of this size into the default message
    /// limit. Default: 40 MiB.
    pub max_attachment_download_size: usize,
    /// Soft time budget of one sync: when it is used up, the sync stops between
    /// fetch batches and folders and reports the rest as partial or deferred; the
    /// next sync continues. Default: 10 minutes.
    pub sync_budget: Duration,
    /// Hard limit for one sync (or Sent-folder save), after which it is aborted;
    /// at least `sync_budget`. Default: 20 minutes.
    pub sync_timeout: Duration,
    /// Largest draft: text, HTML and attachment data together, in bytes.
    /// Default: 25 MiB.
    pub max_draft_size: usize,
    /// Most recipients (To, Cc and Bcc together) per message. Default: 100.
    pub max_recipients: usize,
    /// Most attachments per message. Default: 50.
    pub max_attachments: usize,
    /// Largest single attachment, in bytes. Default: 20 MiB.
    pub max_attachment_size: usize,
    /// Most accounts one owner may add. Default: 20.
    pub max_accounts_per_owner: u32,
    /// Most messages stored per account (all folders together). Sync stores the
    /// oldest messages first (by UID within each folder) and stops at the cap;
    /// it reports [`FolderSyncReport::quota_reached`]. Default: 250 000.
    pub max_messages_per_account: u64,
    /// Mail-server connections (IMAP and SMTP) open at once in the whole engine.
    /// Default: 64.
    pub max_connections: usize,
    /// Mail-server connections open at once per owner; at most
    /// `max_connections`. Default: 4.
    pub max_connections_per_owner: usize,
    /// Connections open at once for password checks ([`Engine::verify_login`]),
    /// counted apart from `max_connections`: checks never take connections from
    /// syncs, and syncs never from checks. Default: 8.
    pub max_verify_connections: usize,
    /// Connections open at once for watching Inboxes with IMAP IDLE
    /// ([`OwnerHandle::watch_inbox`]), counted apart from `max_connections`:
    /// a watcher, which holds its connection for as long as it watches, never
    /// takes one from syncs, sending or reading. Default:
    /// [`crate::watch::MAX_WATCHERS`] (256).
    pub max_watchers: usize,
    /// Such connections per owner; at most `max_watchers`. Default:
    /// [`crate::watch::MAX_WATCHERS_PER_OWNER`] (32).
    pub max_watchers_per_owner: usize,
    /// How long an operation waits for a free connection slot before failing as
    /// busy. Default: 10 seconds.
    pub connection_wait: Duration,
    /// Credential checks ([`OwnerHandle::add_account`]) an owner may make in a
    /// burst. Default: 5.
    pub account_checks_per_owner: u32,
    /// One more credential check becomes available per owner after each such
    /// interval, up to the burst. Default: 1 minute.
    pub account_check_interval: Duration,
    /// How long a [`OwnerHandle::send_message`] idempotency key is remembered.
    /// Default: 24 hours.
    pub send_key_retention: Duration,
    /// Most idempotency keys remembered per account (the oldest completed ones are
    /// forgotten first). Default: 1000.
    pub max_send_keys_per_account: u32,
    /// Longest search text [`OwnerHandle::search`] accepts, in characters; longer
    /// text is refused. Default: 200; at most
    /// [`EngineLimits::MAX_SEARCH_CHARS`].
    pub max_search_chars: usize,
    /// Most words in one search; more are refused. Default: 10.
    pub max_search_words: usize,
    /// Most conversations on one page of search results (at most
    /// [`Paging::MAX_LIMIT`]). Default: 100.
    pub max_search_results: u32,
    /// Longest time one search may use the store; past it, it is stopped and fails
    /// with [`ErrorCode::Timeout`]. Default: 3 seconds.
    pub search_timeout: Duration,
    /// Largest HTML part [`OwnerHandle::render_html`] sanitises, in bytes after
    /// decoding (1 B to 16 MiB); a larger one is not shown
    /// ([`HtmlProblem::TooLarge`]). Default: 2 MiB.
    pub max_html_size: usize,
    /// Most elements in sanitised HTML (1 to 1 000 000); more is not shown
    /// ([`HtmlProblem::TooComplex`]). Default: 50 000.
    pub max_html_elements: usize,
    /// Deepest nesting of elements in sanitised HTML (1 to 512); deeper is not
    /// shown ([`HtmlProblem::TooComplex`]). Default: 256.
    pub max_html_depth: usize,
    /// Largest image embedded in sanitised HTML (an inline `cid:` part or a
    /// `data:` URL), decoded; larger ones are removed. Default: 2 MiB.
    pub max_html_image_size: usize,
    /// Most image bytes embedded in the sanitised HTML of one message, all
    /// images together (at least `max_html_image_size`, at most 64 MiB); the
    /// images past it are removed. Default: 5 MiB.
    pub max_html_images_total: usize,
    /// Most attributes on all elements the HTML tree builder creates in one
    /// sanitising pass, copies of recreated formatting elements included (1 to
    /// 8 000 000); more is not shown ([`HtmlProblem::TooComplex`]).
    /// Default: 400 000 (four per node at the default node bound).
    pub max_html_attributes: usize,
    /// Most attributes on one element seen by the tree builder (1 to 10 000);
    /// more is not shown ([`HtmlProblem::TooComplex`]). Default: 256.
    pub max_html_element_attributes: usize,
    /// Most bytes of attribute names and values on all elements the tree
    /// builder creates in one pass, as a multiple of the pass's input length
    /// (1 to 16), plus 1 MiB; more is not shown ([`HtmlProblem::TooComplex`]).
    /// Default: 2.
    pub html_attribute_bytes_ratio: usize,
    /// Most steps the sanitiser's document may take over lists of children
    /// and attributes in one pass (1 to 1 000 000 000): finding the sibling
    /// to insert before, removing a child, moving children. Foster parenting
    /// (content misplaced in a table) does this for every misplaced token, so
    /// a wide document can make it quadratic; more is not shown
    /// ([`HtmlProblem::TooComplex`]). Default: 50 000 000 (about 15 ms).
    pub max_html_tree_steps: usize,
    /// Most parse errors in one sanitising pass (1 to 10 000 000; the
    /// sanitiser's document keeps them all); more is not shown
    /// ([`HtmlProblem::TooComplex`]). Default: 100 000.
    pub max_html_parse_errors: usize,
    /// Time budget of one [`OwnerHandle::render_html`] (parsing the message and
    /// sanitising); past it, the HTML is not shown ([`HtmlProblem::TimedOut`]).
    /// The sanitiser checks the deadline itself while it runs and stops; the
    /// call stops waiting a second after the budget at the latest.
    /// Default: 2 seconds.
    pub html_time_budget: Duration,
    /// [`OwnerHandle::render_html`] calls sanitising at once in the whole
    /// engine; a call waits for a slot at most one second (or
    /// `connection_wait` when shorter), then fails as busy. Default: 4.
    pub max_html_renders: usize,
    /// Sanitisations at once for one owner (at most half of
    /// `max_html_renders`, or 1 when that is 1); one more fails as busy at
    /// once. Results already remembered need none. Default: 2.
    pub max_html_renders_per_owner: usize,
    /// Sanitisations an owner may start in a burst (1 to 10 000); then one
    /// more per `html_render_interval`, and a call past that fails as busy.
    /// Results already remembered need none. Default: 60.
    pub html_render_burst: u32,
    /// How often an owner gets back one sanitisation of the burst. Default:
    /// 1 second.
    pub html_render_interval: Duration,
    /// Memory limit of one HTML worker process, in bytes, with
    /// [`HtmlWorker::Process`] (at least
    /// [`EngineLimits::min_html_worker_memory`], 250 MiB at the default HTML
    /// limits, and at most 64 GiB); a worker that needs more is stopped and the
    /// message is not shown ([`HtmlProblem::TooComplex`]). The largest
    /// measured sanitisations at the default limits peak at about 60 to 70 MB;
    /// the estimated bound is about 120 MB. Up to `max_html_renders` workers
    /// run at once. Default: 256 MiB.
    pub html_worker_memory: u64,
    /// Most messages one mail action (flags, move, archive, delete, junk) may
    /// change, counted after conversations are expanded to their messages in the
    /// folder. A larger request is refused before anything is changed.
    /// Default: 1000.
    pub max_action_messages: usize,
    /// How long a mail action waits for a running sync (or another action) of
    /// the account to finish before it fails as busy. Default: 10 s.
    pub action_lock_wait: Duration,
    /// Time limit for one move (archive, delete, junk), connection and login
    /// included (every IMAP command also has its own time limit). When it ends a
    /// move half-way, the engine reconnects once (for at most 30 s more) to undo
    /// what it can and reports the rest per message. Default: 2 min.
    pub action_timeout: Duration,
    /// Time limit for one flag change (read, flagged), connection and login
    /// included; at most `action_timeout`. Flag changes are small, so a slow
    /// mail server holds an action slot for much less time. Default: 20 s.
    pub flag_action_timeout: Duration,
    /// Time limit for checking a filter rule on the stored messages (Apply To
    /// Mail Already Here, counting or applying); past it nothing is changed
    /// and the call fails as busy. At most 1 hour. Default:
    /// [`crate::filter_apply::SCAN_TIME`] (10 s).
    pub apply_scan_time: Duration,
    /// Most bytes of calendar and contacts items (DAV, [`crate::dav`]) stored
    /// per account, all its calendars and address books together (each is
    /// also capped at [`crate::dav::MAX_COLLECTION_BYTES`]). A sync that
    /// reaches it stops with [`crate::dav::DavSync::TooLargeToKeep`] and
    /// keeps what it has. Default: 1 GiB.
    pub max_dav_bytes_per_account: u64,
    /// Most calendar and contacts items stored per account (each collection
    /// is also capped at [`crate::dav::MAX_ITEMS_PER_COLLECTION`]).
    /// Default: 200 000.
    pub max_dav_items_per_account: u64,
    /// Most bytes of calendar and contacts items stored per owner, all
    /// accounts together. Default: 4 GiB.
    pub max_dav_bytes_per_owner: u64,
    /// Most calendar and contacts items stored per owner, all accounts
    /// together. Default: 800 000.
    pub max_dav_items_per_owner: u64,
}

impl Default for EngineLimits {
    fn default() -> Self {
        Self {
            max_body_size: 64 * 1024 * 1024,
            max_body_fetches: 16,
            max_body_fetches_per_account: 2,
            body_cache_per_account: 512 * 1024 * 1024,
            max_attachment_download_size: 40 * 1024 * 1024,
            sync_budget: Duration::from_mins(10),
            sync_timeout: Duration::from_mins(20),
            max_draft_size: 25 * 1024 * 1024,
            max_recipients: 100,
            max_attachments: 50,
            max_attachment_size: 20 * 1024 * 1024,
            max_accounts_per_owner: 20,
            max_messages_per_account: 250_000,
            max_connections: 64,
            max_connections_per_owner: 4,
            max_verify_connections: 8,
            max_watchers: crate::watch::MAX_WATCHERS,
            max_watchers_per_owner: crate::watch::MAX_WATCHERS_PER_OWNER,
            connection_wait: Duration::from_secs(10),
            account_checks_per_owner: 5,
            account_check_interval: Duration::from_mins(1),
            send_key_retention: Duration::from_hours(24),
            max_send_keys_per_account: 1000,
            max_search_chars: 200,
            max_search_words: 10,
            max_search_results: 100,
            search_timeout: Duration::from_secs(3),
            max_html_size: 2 * 1024 * 1024,
            max_html_elements: 50_000,
            max_html_depth: 256,
            max_html_image_size: 2 * 1024 * 1024,
            max_html_images_total: 5 * 1024 * 1024,
            max_html_attributes: 400_000,
            max_html_element_attributes: 256,
            html_attribute_bytes_ratio: 2,
            max_html_tree_steps: 50_000_000,
            max_html_parse_errors: 100_000,
            html_time_budget: Duration::from_secs(2),
            max_html_renders: 4,
            max_html_renders_per_owner: 2,
            html_render_burst: 60,
            html_render_interval: Duration::from_secs(1),
            html_worker_memory: 256 * 1024 * 1024,
            max_action_messages: 1000,
            action_lock_wait: Duration::from_secs(10),
            action_timeout: Duration::from_mins(2),
            flag_action_timeout: Duration::from_secs(20),
            apply_scan_time: crate::filter_apply::SCAN_TIME,
            max_dav_bytes_per_account: 1024 * 1024 * 1024,
            max_dav_items_per_account: 200_000,
            max_dav_bytes_per_owner: 4 * 1024 * 1024 * 1024,
            max_dav_items_per_owner: 800_000,
        }
    }
}

impl EngineLimits {
    /// Most concurrent body downloads or connections that can be configured.
    const MAX_CONCURRENCY: usize = 10_000;

    /// Most messages one mail action can be configured to change.
    const MAX_ACTION_MESSAGES: usize = 10_000;

    fn validate_actions(&self) -> Result<()> {
        if self.max_action_messages == 0 || self.max_action_messages > Self::MAX_ACTION_MESSAGES {
            return Err(Error::invalid_config(
                "limits.max_action_messages",
                format!("must be between 1 and {}", Self::MAX_ACTION_MESSAGES),
            ));
        }
        for (field, value) in [
            ("limits.action_lock_wait", self.action_lock_wait),
            ("limits.action_timeout", self.action_timeout),
            ("limits.flag_action_timeout", self.flag_action_timeout),
            ("limits.apply_scan_time", self.apply_scan_time),
        ] {
            if value.is_zero() || value > Duration::from_hours(1) {
                return Err(Error::invalid_config(
                    field,
                    "must be more than 0 and at most one hour",
                ));
            }
        }
        if self.flag_action_timeout > self.action_timeout {
            return Err(Error::invalid_config(
                "limits.flag_action_timeout",
                "must not exceed limits.action_timeout",
            ));
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        self.validate_actions()?;
        if self.max_body_size == 0 || self.max_body_size > MAX_RESPONSE {
            return Err(Error::invalid_config(
                "limits.max_body_size",
                format!("must be between 1 and {MAX_RESPONSE} bytes"),
            ));
        }
        if self.max_attachment_download_size == 0
            || self.max_attachment_download_size > MAX_RESPONSE
        {
            return Err(Error::invalid_config(
                "limits.max_attachment_download_size",
                format!("must be between 1 and {MAX_RESPONSE} bytes"),
            ));
        }
        self.validate_concurrency()?;
        if self.sync_timeout.is_zero() || self.sync_timeout < self.sync_budget {
            return Err(Error::invalid_config(
                "limits.sync_timeout",
                "must be positive and at least limits.sync_budget",
            ));
        }
        for (field, value) in [
            ("limits.max_draft_size", self.max_draft_size),
            ("limits.max_recipients", self.max_recipients),
        ] {
            if value == 0 {
                return Err(Error::invalid_config(field, "must not be 0"));
            }
        }
        for (field, value) in [
            ("limits.max_accounts_per_owner", self.max_accounts_per_owner),
            (
                "limits.account_checks_per_owner",
                self.account_checks_per_owner,
            ),
            (
                "limits.max_send_keys_per_account",
                self.max_send_keys_per_account,
            ),
        ] {
            if value == 0 {
                return Err(Error::invalid_config(field, "must not be 0"));
            }
        }
        if self.max_messages_per_account == 0 {
            return Err(Error::invalid_config(
                "limits.max_messages_per_account",
                "must not be 0",
            ));
        }
        self.validate_dav()?;
        for (field, value) in [
            ("limits.connection_wait", self.connection_wait),
            ("limits.account_check_interval", self.account_check_interval),
        ] {
            if value.is_zero() {
                return Err(Error::invalid_config(field, "must be positive"));
            }
        }
        self.validate_search()?;
        self.validate_html()?;
        if self.send_key_retention < Duration::from_secs(1) {
            return Err(Error::invalid_config(
                "limits.send_key_retention",
                "must be at least one second",
            ));
        }
        Ok(())
    }

    /// The body-fetch, connection and watcher slots.
    fn validate_concurrency(&self) -> Result<()> {
        for (field, value) in [
            ("limits.max_body_fetches", self.max_body_fetches),
            (
                "limits.max_body_fetches_per_account",
                self.max_body_fetches_per_account,
            ),
            ("limits.max_connections", self.max_connections),
            (
                "limits.max_connections_per_owner",
                self.max_connections_per_owner,
            ),
            ("limits.max_verify_connections", self.max_verify_connections),
            ("limits.max_watchers", self.max_watchers),
            ("limits.max_watchers_per_owner", self.max_watchers_per_owner),
        ] {
            if value == 0 || value > Self::MAX_CONCURRENCY {
                return Err(Error::invalid_config(
                    field,
                    format!("must be between 1 and {}", Self::MAX_CONCURRENCY),
                ));
            }
        }
        if self.max_connections_per_owner > self.max_connections {
            return Err(Error::invalid_config(
                "limits.max_connections_per_owner",
                "must not exceed limits.max_connections",
            ));
        }
        if self.max_watchers_per_owner > self.max_watchers {
            return Err(Error::invalid_config(
                "limits.max_watchers_per_owner",
                "must not exceed limits.max_watchers",
            ));
        }
        Ok(())
    }

    /// The calendar and contacts storage caps.
    fn validate_dav(&self) -> Result<()> {
        for (field, value) in [
            (
                "limits.max_dav_bytes_per_account",
                self.max_dav_bytes_per_account,
            ),
            (
                "limits.max_dav_items_per_account",
                self.max_dav_items_per_account,
            ),
            (
                "limits.max_dav_bytes_per_owner",
                self.max_dav_bytes_per_owner,
            ),
            (
                "limits.max_dav_items_per_owner",
                self.max_dav_items_per_owner,
            ),
        ] {
            if value == 0 {
                return Err(Error::invalid_config(field, "must not be 0"));
            }
        }
        Ok(())
    }

    /// The sanitiser's limits.
    pub(crate) fn html_limits(&self) -> HtmlLimits {
        HtmlLimits {
            max_html_bytes: self.max_html_size,
            max_elements: self.max_html_elements,
            max_depth: self.max_html_depth,
            max_image_bytes: self.max_html_image_size,
            max_images_total: self.max_html_images_total,
            max_attributes: self.max_html_attributes,
            max_element_attributes: self.max_html_element_attributes,
            attribute_bytes_ratio: self.html_attribute_bytes_ratio,
            max_tree_steps: self.max_html_tree_steps,
            max_parse_errors: self.max_html_parse_errors,
        }
    }

    fn validate_html(&self) -> Result<()> {
        const MIB: usize = 1024 * 1024;
        for (field, value, max) in [
            ("limits.max_html_size", self.max_html_size, 16 * MIB),
            (
                "limits.max_html_elements",
                self.max_html_elements,
                1_000_000,
            ),
            ("limits.max_html_depth", self.max_html_depth, 512),
            (
                "limits.max_html_image_size",
                self.max_html_image_size,
                64 * MIB,
            ),
            (
                "limits.max_html_images_total",
                self.max_html_images_total,
                64 * MIB,
            ),
            (
                "limits.max_html_renders",
                self.max_html_renders,
                Self::MAX_CONCURRENCY,
            ),
            (
                "limits.max_html_attributes",
                self.max_html_attributes,
                8_000_000,
            ),
            (
                "limits.max_html_element_attributes",
                self.max_html_element_attributes,
                10_000,
            ),
            (
                "limits.html_attribute_bytes_ratio",
                self.html_attribute_bytes_ratio,
                16,
            ),
            (
                "limits.max_html_tree_steps",
                self.max_html_tree_steps,
                1_000_000_000,
            ),
            (
                "limits.max_html_parse_errors",
                self.max_html_parse_errors,
                10_000_000,
            ),
        ] {
            if value == 0 || value > max {
                return Err(Error::invalid_config(
                    field,
                    format!("must be between 1 and {max}"),
                ));
            }
        }
        if self.max_html_images_total < self.max_html_image_size {
            return Err(Error::invalid_config(
                "limits.max_html_images_total",
                "must be at least limits.max_html_image_size",
            ));
        }
        if self.html_time_budget.is_zero() {
            return Err(Error::invalid_config(
                "limits.html_time_budget",
                "must be positive",
            ));
        }
        // At most half of the engine's slots, so one person cannot hold them
        // all (with a single slot, that one).
        if self.max_html_renders_per_owner == 0
            || self.max_html_renders_per_owner > (self.max_html_renders / 2).max(1)
        {
            return Err(Error::invalid_config(
                "limits.max_html_renders_per_owner",
                "must be between 1 and half of limits.max_html_renders",
            ));
        }
        if self.html_render_burst == 0 || self.html_render_burst > 10_000 {
            return Err(Error::invalid_config(
                "limits.html_render_burst",
                "must be between 1 and 10000",
            ));
        }
        if self.html_render_interval.is_zero() {
            return Err(Error::invalid_config(
                "limits.html_render_interval",
                "must be positive",
            ));
        }
        self.validate_html_worker()
    }

    fn validate_html_worker(&self) -> Result<()> {
        let least = self.min_html_worker_memory();
        if self.html_worker_memory < least || self.html_worker_memory > Self::MAX_HTML_WORKER_MEMORY
        {
            return Err(Error::invalid_config(
                "limits.html_worker_memory",
                format!(
                    "must be between {least} bytes ({} MiB: 128 MiB plus 36 times \
                     limits.max_html_size plus 10 times limits.max_html_images_total, what \
                     the largest messages the HTML limits let through need) and {} bytes \
                     (64 GiB)",
                    least.div_ceil(1024 * 1024),
                    Self::MAX_HTML_WORKER_MEMORY
                ),
            ));
        }
        Ok(())
    }

    /// Smallest [`EngineLimits::html_worker_memory`] for these HTML limits:
    /// [`EngineLimits::MIN_HTML_WORKER_MEMORY`] plus 36 times
    /// `max_html_size` plus 10 times `max_html_images_total` (250 MiB at the
    /// defaults). Below it, messages the HTML limits let through could be
    /// refused for memory.
    ///
    /// Measured (debug build on Windows through the worker's capped
    /// allocator, so the Rust heap only, the worker's copies of the request
    /// included; the smallest limit at which each message still shows, by
    /// bisection, 1 MiB steps): a table followed by 2 MiB of line feeds,
    /// 57 MiB, about 28.5 bytes per HTML byte, the worst shown shape per byte;
    /// 2 MB of ordinary newsletter HTML, 17 MiB (9 per byte); 4.8 MiB of
    /// inline PNGs with almost no HTML, 40 MiB (8.3 per image byte: the
    /// request and its decoded copy, the base64 `data:` URL, and that URL
    /// again in every pass's document and output); the two together, 60 MiB;
    /// 98 000 nodes, 19 MiB. So 36 per HTML byte and 10 per image byte (the
    /// measured worst with about a quarter more for shapes not measured), and
    /// a base of 128 MiB for what the sanitiser's other bounds allow whatever
    /// the size (about 45 MB of copied attributes, rewritten values, kept
    /// parse errors and text nodes in the estimated bound), the sanitising
    /// thread's 8 MiB stack, the executable's data, and on Linux the C
    /// library's arenas, which `RLIMIT_DATA` also counts. Messages that would
    /// be refused anyway (too complex, timed out) may be refused for memory
    /// instead; the outcome is the same.
    pub fn min_html_worker_memory(&self) -> u64 {
        Self::MIN_HTML_WORKER_MEMORY
            .saturating_add((self.max_html_size as u64).saturating_mul(36))
            .saturating_add((self.max_html_images_total as u64).saturating_mul(10))
    }

    /// The base of [`EngineLimits::min_html_worker_memory`] (what any
    /// sanitisation may need whatever the message's size).
    pub const MIN_HTML_WORKER_MEMORY: u64 = 128 * 1024 * 1024;

    /// Largest [`EngineLimits::html_worker_memory`].
    pub const MAX_HTML_WORKER_MEMORY: u64 = 64 * 1024 * 1024 * 1024;

    /// Largest [`EngineLimits::max_search_chars`] (security review A-L9):
    /// the search text becomes one query (a `tsquery` on PostgreSQL, an FTS5
    /// match on SQLite) and is matched against every indexed message, so
    /// its length stays small whatever the configuration.
    pub const MAX_SEARCH_CHARS: usize = 1_000;

    fn validate_search(&self) -> Result<()> {
        for (field, value) in [
            ("limits.max_search_chars", self.max_search_chars),
            ("limits.max_search_words", self.max_search_words),
        ] {
            if value == 0 {
                return Err(Error::invalid_config(field, "must not be 0"));
            }
        }
        if self.max_search_chars > Self::MAX_SEARCH_CHARS {
            return Err(Error::invalid_config(
                "limits.max_search_chars",
                format!("must be at most {}", Self::MAX_SEARCH_CHARS),
            ));
        }
        if self.max_search_results == 0 || self.max_search_results > Paging::MAX_LIMIT {
            return Err(Error::invalid_config(
                "limits.max_search_results",
                format!("must be between 1 and {}", Paging::MAX_LIMIT),
            ));
        }
        if self.search_timeout.is_zero() {
            return Err(Error::invalid_config(
                "limits.search_timeout",
                "must be positive",
            ));
        }
        Ok(())
    }
}

/// Options for [`Engine::open`]. Build with [`EngineOptions::new`] and change
/// [`EngineOptions::limits`] or [`EngineOptions::policy`] if needed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EngineOptions {
    /// Location of the local mail store.
    pub store: StoreLocation,
    /// Where account passwords are kept. Never the mail store.
    pub secrets: Arc<dyn SecretStore>,
    /// Resource and fairness limits.
    pub limits: EngineLimits,
    /// Which mail servers the engine may connect to. Default:
    /// [`ConnectPolicy::server`]; the desktop app passes
    /// [`ConnectPolicy::desktop`].
    pub policy: ConnectPolicy,
    /// How HTML mail is sanitised ([`OwnerHandle::render_html`]). Default:
    /// [`HtmlWorker::InProcess`]; the server passes [`HtmlWorker::Process`]
    /// (see `html_worker.rs`).
    pub html_worker: HtmlWorker,
    /// Addresses Load Images never fetches pictures from, on top of the
    /// built-in refusals ([`crate::remote_images`]). Default: none; the server
    /// passes `WEMAILIT_IMAGES_DENY`.
    pub picture_deny: crate::net::PictureDenyList,
    /// Test hooks. Without the `test-support` feature (every production build)
    /// this is an empty value with nothing to set, so it changes nothing.
    pub test_hooks: TestHooks,
}

impl EngineOptions {
    /// Options with the default [`EngineLimits`], the `server`
    /// [`ConnectPolicy`] and in-process HTML sanitising.
    pub fn new(store: StoreLocation, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            secrets,
            limits: EngineLimits::default(),
            policy: ConnectPolicy::server(),
            html_worker: HtmlWorker::InProcess,
            picture_deny: crate::net::PictureDenyList::default(),
            test_hooks: TestHooks::default(),
        }
    }
}

/// Hooks other crates' tests use to point an engine at a fake mail server.
///
/// Without the `test-support` cargo feature this type is empty and has no
/// methods: it exists so a host can carry it through its own options without any
/// `cfg` of its own, and it cannot change anything. With the feature (enabled only
/// from `[dev-dependencies]`, and refused in release builds),
/// [`TestHooks::trust_roots`] replaces the platform trust store with given test
/// roots. Certificates and host names are still verified, plaintext stays refused
/// and the [`ConnectPolicy`] still applies.
#[derive(Clone, Default)]
pub struct TestHooks {
    #[cfg(feature = "test-support")]
    tls: Option<Arc<rustls::ClientConfig>>,
    /// Load Images may fetch pictures from loopback addresses on this one
    /// port (a test's local listener); every other address and port stays
    /// refused.
    #[cfg(feature = "test-support")]
    picture_loopback_port: Option<u16>,
    /// Calendars subscribed by address may be fetched from loopback
    /// addresses on this one port (a test's local listener); every other
    /// address and port stays refused.
    #[cfg(feature = "test-support")]
    feed_loopback_port: Option<u16>,
    /// Other limits on the calendar fetches a person asks for (how many in
    /// ten minutes, and the seconds between two Refresh Now of one
    /// subscription): a test asks for more, faster, than a person would.
    #[cfg(feature = "test-support")]
    feed_budget: Option<(usize, i64)>,
    /// Names the fetcher of subscribed calendars and of mail settings
    /// resolves from this table instead of the system's resolver (a test's
    /// names for its local listener and for suggested servers); names not
    /// in it are not found.
    #[cfg(feature = "test-support")]
    feed_names: Option<Arc<std::collections::HashMap<String, Vec<std::net::IpAddr>>>>,
    /// Names the mail connections (IMAP, SMTP, filters) and Detect Settings
    /// resolve from this table instead of the system's resolver; names not in
    /// it are not found.
    #[cfg(feature = "test-support")]
    mail_names: Option<Arc<std::collections::HashMap<String, Vec<std::net::IpAddr>>>>,
    /// The filter service (ManageSieve) is asked on this port of the
    /// account's mail host instead of 4190 (a test's local listener).
    #[cfg(feature = "test-support")]
    sieve_port: Option<u16>,
    /// The calendar and contacts service (DAV) is asked on this port of the
    /// account's mail host instead of 443 (a test's local listener).
    #[cfg(feature = "test-support")]
    dav_port: Option<u16>,
    /// The time limit of a filters or vacation reply read or save instead of
    /// [`FILTERS_TIME`] (a test of what a time-out leaves behind).
    #[cfg(feature = "test-support")]
    filters_time: Option<Duration>,
    /// Detect Settings ([`Engine::detect_mailcow`]) asks IMAP and SMTP on
    /// these ports (and the filter and DAV services on the ports above) and
    /// may use loopback addresses (a test's local listeners).
    #[cfg(feature = "test-support")]
    detect_ports: Option<(u16, u16)>,
    /// A host that would open its store elsewhere opens this SQLite file
    /// instead (a test that needs a store the SQLite engine wrote).
    #[cfg(feature = "test-support")]
    sqlite_store: Option<std::path::PathBuf>,
    /// Every account added counts as made for a Mailcow server (a test's
    /// fake cannot listen on Mailcow's own ports).
    #[cfg(feature = "test-support")]
    mailcow_accounts: bool,
    /// Mail connections to 993 and 587 go to these ports of the same host
    /// (a test's fakes for a Mail Server set up as Mailcow).
    #[cfg(feature = "test-support")]
    mailcow_ports: Option<(u16, u16)>,
}

impl fmt::Debug for TestHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(feature = "test-support")]
        if self.tls.is_some() {
            return f.write_str("TestHooks(test roots)");
        }
        f.write_str("TestHooks(none)")
    }
}

impl TestHooks {
    /// The TLS client configuration these hooks put in place of the platform
    /// trust store, for a host that opens its own TLS connections (the server's
    /// single sign-on client). Always `None` without the `test-support` feature,
    /// that is in every release build.
    pub fn tls_client_config(&self) -> Option<Arc<rustls::ClientConfig>> {
        #[cfg(feature = "test-support")]
        {
            self.tls.clone()
        }
        #[cfg(not(feature = "test-support"))]
        {
            None
        }
    }

    /// The store a host opens: `location`, or the SQLite file of
    /// [`TestHooks::with_sqlite_store`]. Always `location` without the
    /// `test-support` feature, that is in every release build.
    pub fn store_location(&self, location: StoreLocation) -> StoreLocation {
        #[cfg(feature = "test-support")]
        if let Some(path) = &self.sqlite_store {
            return StoreLocation::File(path.clone());
        }
        location
    }
}

/// A test's table of names: lower case, without a trailing dot.
#[cfg(feature = "test-support")]
fn names_table(
    names: &[(&str, std::net::IpAddr)],
) -> std::collections::HashMap<String, Vec<std::net::IpAddr>> {
    let mut table: std::collections::HashMap<String, Vec<std::net::IpAddr>> =
        std::collections::HashMap::new();
    for (name, ip) in names {
        table
            .entry(name.trim_end_matches('.').to_ascii_lowercase())
            .or_default()
            .push(*ip);
    }
    table
}

#[cfg(feature = "test-support")]
impl TestHooks {
    /// Trust only these DER-encoded root certificates instead of the platform
    /// trust store.
    ///
    /// # Errors
    ///
    /// [`Error::Tls`] if a certificate cannot be used as a root.
    pub fn trust_roots(roots: &[Vec<u8>]) -> Result<Self> {
        let roots = roots
            .iter()
            .map(|der| rustls::pki_types::CertificateDer::from(der.clone()))
            .collect();
        Ok(Self {
            tls: Some(crate::tls::config_with_roots(roots)?),
            picture_loopback_port: None,
            feed_loopback_port: None,
            feed_budget: None,
            feed_names: None,
            mail_names: None,
            sieve_port: None,
            dav_port: None,
            filters_time: None,
            detect_ports: None,
            sqlite_store: None,
            mailcow_accounts: false,
            mailcow_ports: None,
        })
    }

    /// The host opens its store in the SQLite file at `path` instead of
    /// where it would (see [`TestHooks::store_location`]): a test of what
    /// the SQLite engine writes.
    #[must_use]
    pub fn with_sqlite_store(mut self, path: std::path::PathBuf) -> Self {
        self.sqlite_store = Some(path);
        self
    }

    /// Every account added counts as made for a Mailcow server
    /// ([`crate::AccountConfig::made_for_mailcow`]): a test's fake mail server
    /// cannot listen on Mailcow's own ports. Every other check still applies.
    #[must_use]
    pub fn with_mailcow_accounts(mut self) -> Self {
        self.mailcow_accounts = true;
        self
    }

    /// Mail connections to Mailcow's own ports (993 and 587) go to `imap` and
    /// `smtp` of the same host instead: a test's local listeners for a Mail
    /// Server set up as Mailcow. Every check is still made for 993 and 587.
    #[must_use]
    pub fn with_mailcow_ports(mut self, imap: u16, smtp: u16) -> Self {
        self.mailcow_ports = Some((imap, smtp));
        self
    }

    /// Detect Settings looks for IMAP on `imap` and SMTP on `smtp` instead of
    /// 993 and 587 (the filter and DAV services on the ports of
    /// [`TestHooks::with_sieve_port`] and [`TestHooks::with_dav_port`], if
    /// set), and may use loopback addresses: a test's local listeners. Every
    /// other check still applies.
    #[must_use]
    pub fn with_detect_ports(mut self, imap: u16, smtp: u16) -> Self {
        self.detect_ports = Some((imap, smtp));
        self
    }

    /// Gives a filters or vacation reply read or save at most `limit`
    /// instead of the usual two minutes.
    #[must_use]
    pub fn with_filters_time(mut self, limit: Duration) -> Self {
        self.filters_time = Some(limit);
        self
    }

    /// Lets Load Images fetch pictures from loopback addresses on exactly
    /// `port` (a test's local listener; in production only public addresses
    /// on ports 80 and 443 are fetched from). Every other check still applies.
    #[must_use]
    pub fn allow_picture_loopback_port(mut self, port: u16) -> Self {
        self.picture_loopback_port = Some(port);
        self
    }

    /// Lets subscribed calendars be fetched from loopback addresses on
    /// exactly `port` (a test's local listener; in production only public
    /// addresses on port 443 are fetched from). Every other check still
    /// applies.
    #[must_use]
    pub fn allow_feed_loopback_port(mut self, port: u16) -> Self {
        self.feed_loopback_port = Some(port);
        self
    }

    /// Resolves the names of calendar fetches and mail settings lookups
    /// (and the servers a lookup suggests) from `names` instead of the
    /// system's resolver; any other name is not found. Every other check
    /// still applies.
    #[must_use]
    pub fn with_feed_names(mut self, names: &[(&str, std::net::IpAddr)]) -> Self {
        self.feed_names = Some(Arc::new(names_table(names)));
        self
    }

    /// Resolves the names of mail connections (IMAP, SMTP, filters) and of
    /// Detect Settings from `names` instead of the system's resolver; any
    /// other name is not found. Apart from [`TestHooks::with_feed_names`],
    /// so a test can give a name one answer for a lookup and another when it
    /// is connected to. Every other check still applies.
    #[must_use]
    pub fn with_mail_names(mut self, names: &[(&str, std::net::IpAddr)]) -> Self {
        self.mail_names = Some(Arc::new(names_table(names)));
        self
    }

    /// Lets a person ask for `fetches` calendar fetches in ten minutes, and
    /// refresh one subscription by hand again after `gap_secs` (instead of
    /// 10 and 60 seconds).
    #[must_use]
    pub fn with_feed_budget(mut self, fetches: usize, gap_secs: i64) -> Self {
        self.feed_budget = Some((fetches, gap_secs));
        self
    }

    /// Asks the filter service (ManageSieve) of an account's mail host on
    /// `port` instead of 4190 (a test's local listener). The host is still the
    /// account's own and every other check still applies.
    #[must_use]
    pub fn with_sieve_port(mut self, port: u16) -> Self {
        self.sieve_port = Some(port);
        self
    }

    /// Asks the calendar and contacts service (DAV) of an account's mail host
    /// on `port` instead of 443 (a test's local listener). The host is still
    /// the account's own and every other check still applies.
    #[must_use]
    pub fn with_dav_port(mut self, port: u16) -> Self {
        self.dav_port = Some(port);
        self
    }
}

/// A caller-chosen key that makes [`OwnerHandle::send_message`] idempotent: a
/// second send with the same key on the same account, within
/// [`EngineLimits::send_key_retention`], does not send again but returns the first
/// send's outcome.
///
/// 1 to 128 ASCII letters, digits and `.`, `_`, `:` or `-` (for example a UUID
/// the client generated when the user pressed Send).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// Longest key, in bytes.
    pub const MAX_LEN: usize = 128;

    /// Builds a key.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] (field `idempotency_key`) if the value is empty,
    /// too long or contains other characters.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.is_empty()
            || value.len() > Self::MAX_LEN
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        {
            return Err(Error::invalid_config(
                "idempotency_key",
                format!(
                    "must be 1 to {} ASCII letters, digits, '.', '_', ':' or '-'",
                    Self::MAX_LEN
                ),
            ));
        }
        Ok(Self(value))
    }

    /// The key as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IdempotencyKey({})", self.0)
    }
}

/// The result of [`OwnerHandle::send_message`]: the message **was sent**.
#[derive(Debug)]
pub struct SendOutcome {
    /// What the SMTP server accepted and refused.
    pub report: SendReport,
    /// The copy for the Sent folder, which is saved in the background.
    pub sent_copy: SentCopyHandle,
    /// The message was sent by an earlier call with the same idempotency key; this
    /// call sent nothing.
    pub replayed: bool,
}

/// The pending outcome of saving a sent message to the Sent folder. The save runs
/// in the background whether or not this handle is awaited or kept; dropping it
/// does not cancel the save.
#[derive(Debug)]
pub struct SentCopyHandle {
    rx: oneshot::Receiver<SentCopy>,
    /// With a send that continued a saved draft: what became of the draft.
    draft: Option<oneshot::Receiver<DraftRemoval>>,
}

impl SentCopyHandle {
    fn ready(copy: SentCopy) -> Self {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(copy);
        Self { rx, draft: None }
    }

    /// Splits off what becomes of the draft the message was written in
    /// ([`Draft::saved_copy`]): `None` when it continued none (or the send
    /// was replayed). It is decided after the Sent copy.
    pub fn into_parts(self) -> (Self, Option<DraftRemovalHandle>) {
        (
            Self {
                rx: self.rx,
                draft: None,
            },
            self.draft.map(|rx| DraftRemovalHandle { rx }),
        )
    }

    /// Waits for the save to finish. Never an error: a failure is
    /// [`SentCopy::Failed`] (the message was sent all the same; do not resend).
    pub async fn outcome(self) -> SentCopy {
        self.rx.await.unwrap_or_else(|_| SentCopy::Failed {
            error: MailError::new(
                ErrorCode::Internal,
                "WeMailIt stopped before the Sent copy was saved.",
            ),
        })
    }
}

/// What becomes of the draft a sent message was written in
/// ([`SentCopyHandle::into_parts`]).
#[derive(Debug)]
pub struct DraftRemovalHandle {
    rx: oneshot::Receiver<DraftRemoval>,
}

impl DraftRemovalHandle {
    /// Waits for it. A draft whose fate is not known (WeMailIt stopped)
    /// reads as [`DraftRemoval::Removing`]: the next sync goes on with it.
    pub async fn outcome(self) -> DraftRemoval {
        self.rx.await.unwrap_or(DraftRemoval::Removing)
    }
}

/// The Sent-copy outcome as remembered with an idempotency key.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum StoredSentCopy {
    Saved {
        folder_id: i64,
        message_id: Option<i64>,
    },
    NoSentFolder,
    Failed {
        code: ErrorCode,
        message: String,
    },
}

impl StoredSentCopy {
    fn from_copy(copy: &SentCopy) -> Option<Self> {
        match copy {
            SentCopy::Saved {
                folder_id,
                message_id,
            } => Some(Self::Saved {
                folder_id: folder_id.0,
                message_id: message_id.map(|m| m.0),
            }),
            SentCopy::NoSentFolder => Some(Self::NoSentFolder),
            SentCopy::Failed { error } => Some(Self::Failed {
                code: error.code,
                message: error.message.clone(),
            }),
            SentCopy::Unknown => None,
        }
    }

    fn into_copy(self) -> SentCopy {
        match self {
            Self::Saved {
                folder_id,
                message_id,
            } => SentCopy::Saved {
                folder_id: FolderId(folder_id),
                message_id: message_id.map(MessageId),
            },
            Self::NoSentFolder => SentCopy::NoSentFolder,
            Self::Failed { code, message } => SentCopy::Failed {
                error: MailError::new(code, message),
            },
        }
    }
}

/// Tests only: pauses the store work of one owner's searches, so a test can act
/// while a search holds a store connection.
#[cfg(test)]
pub(crate) mod search_gate {
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use crate::owner::OwnerId;

    type Gate = (String, Sender<()>, Arc<Mutex<Receiver<()>>>);

    static GATES: Mutex<Vec<Gate>> = Mutex::new(Vec::new());

    /// Pauses `owner`'s searches when their store work starts: the first
    /// receiver gets a message then, and the work goes on when the sender sends.
    pub(crate) fn install(owner: &OwnerId) -> (Receiver<()>, Sender<()>) {
        let (started_tx, started_rx) = channel();
        let (resume_tx, resume_rx) = channel();
        GATES.lock().unwrap().push((
            owner.as_str().to_owned(),
            started_tx,
            Arc::new(Mutex::new(resume_rx)),
        ));
        (started_rx, resume_tx)
    }

    pub(super) fn pass(owner: &OwnerId) {
        let gate = GATES
            .lock()
            .unwrap()
            .iter()
            .find(|g| g.0 == owner.as_str())
            .map(|g| (g.1.clone(), g.2.clone()));
        if let Some((started, resume)) = gate {
            let _ = started.send(());
            let _ = resume.lock().unwrap().recv();
        }
    }
}

/// Runs CPU-heavy or blocking work on Tokio's blocking pool.
pub(crate) async fn blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("background task failed: {e}")))?
}

// ------------------------------------------------------------------- the store

/// Read-only connections of a file or PostgreSQL database used beside the
/// writer.
#[derive(Debug)]
struct Readers {
    location: Arc<StoreLocation>,
    /// Bounds the open reader connections.
    slots: Arc<Semaphore>,
    idle: Mutex<Vec<Store>>,
    /// Shared with the writer ([`Db::retry_at`]).
    retry_at: Arc<Mutex<Option<Backoff>>>,
}

/// Opening fails at once until `until`, with the error of the failed open.
#[derive(Debug)]
struct Backoff {
    until: std::time::Instant,
    error: String,
}

/// Most read-only connections per engine.
const MAX_READERS: usize = 4;

// Searches never hold every reader connection (code review H-2).
const _: () = assert!(crate::calendar::search::SEARCHES_ENGINE_WIDE < MAX_READERS);
// Nor do exports, with the searches together (calendar export review M2).
const _: () = assert!(
    crate::calendar::search::SEARCHES_ENGINE_WIDE + crate::calendar::export::EXPORTS_ENGINE_WIDE
        < MAX_READERS
);

/// A PostgreSQL connection unused for this long is checked with `SELECT 1`
/// before the next call uses it, so the first call after a database restart
/// gets a new connection instead of an error.
const IDLE_CHECK: Duration = Duration::from_secs(10);

/// After a failed connect to PostgreSQL, calls fail at once for this long
/// instead of each trying (and waiting up to the connect timeout) again; they
/// fail with the error the connect gave, so a lasting one stays visible.
const CONNECT_BACKOFF: Duration = Duration::from_secs(2);

/// PostgreSQL: the longest a store call waits for its turn behind the other
/// calls of this engine (on the writer connection, or a read for a reader
/// connection) before it fails as busy. The calls wait as futures, not as
/// threads of the blocking pool (security review A-M2), so the wait costs no
/// thread and can be as patient as SQLite's, where a call waits for the
/// writer's mutex for as long as it takes.
///
/// It is longer than any one call of the engine holds the writer by design:
/// opening the store migrates it, then may index the stored contacts and
/// events again (the store's `REINDEX_TIME`, two minutes each), and a
/// sync batch can take tens of seconds on a busy database. A short bound
/// here failed the calls queued behind such a call although the database
/// was working, which SQLite never does. Waiting for the database itself
/// keeps its own short bounds: the schema's write lock (the store's
/// `MAIL_LOCK_TIMEOUT`, 5 s, as SQLite's busy timeout), the
/// connect timeout and back-off ([`CONNECT_BACKOFF`]), and TCP keepalive for
/// a database that stopped answering; this bound only ends a wait behind a
/// call that hangs past all of them.
const STORE_TURN_WAIT: Duration = Duration::from_mins(5);

/// Lazily opened store, shared by all clones of an [`Engine`]. SQLite work runs on
/// Tokio's blocking pool.
///
/// A file database has one writer connection behind a mutex and up to
/// [`MAX_READERS`] read-only connections (WAL mode: reads do not wait for the
/// writer). An in-memory database has the writer only.
///
/// On PostgreSQL the writer and the readers are connections to the server: a
/// connection that broke (the database restarted, a rollback could not be
/// confirmed, a call left a transaction open) is dropped after the call, one
/// idle for [`IDLE_CHECK`] is checked first, and the next call connects
/// again (calls fail at once for [`CONNECT_BACKOFF`] after a failed
/// connect).
#[derive(Clone)]
pub(crate) struct Db {
    location: Arc<StoreLocation>,
    store: Arc<Mutex<Option<Store>>>,
    readers: Option<Arc<Readers>>,
    /// The store's identifier ([`Engine::store_id`]), read when it is opened.
    id: Arc<std::sync::OnceLock<String>>,
    /// Opening fails at once until then (PostgreSQL: a connect failed).
    retry_at: Arc<Mutex<Option<Backoff>>>,
    /// PostgreSQL: one call at a time takes its turn for the writer here,
    /// waiting as a future at most [`STORE_TURN_WAIT`] (security review
    /// A-M2). `None` on SQLite, whose calls wait for the writer's mutex as
    /// before.
    gate: Option<Arc<Semaphore>>,
}

impl fmt::Debug for Db {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Db")
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

/// The store's writer after a panic poisoned its lock: what the store
/// relies on still holds, so it is used again instead of failing every
/// later operation. Every write runs in a transaction that is rolled back
/// when its guard is dropped during the unwind (one left open is rolled
/// back here); statements are atomic; the deadline and interrupt guards
/// reset on drop; nothing else lives in [`Store`] between calls.
///
/// On PostgreSQL the session is dropped instead and the next call connects
/// again (security review A-L3): what the panic interrupted may have left
/// session state behind (a statement timeout, a half-read result) that a
/// new session does not have.
fn recover_writer(lock: &Mutex<Option<Store>>) -> std::sync::MutexGuard<'_, Option<Store>> {
    lock.lock().unwrap_or_else(|poisoned| {
        lock.clear_poison();
        let mut guard = poisoned.into_inner();
        if guard.as_ref().is_some_and(Store::on_postgres) {
            tracing::warn!(
                "the store was in use when an operation panicked; its database session is \
                 replaced"
            );
            *guard = None;
        } else {
            tracing::warn!("the store was in use when an operation panicked; it is used again");
            if let Some(store) = guard.as_mut() {
                store.roll_back_open_transaction();
            }
        }
        guard
    })
}

/// Opens with `open` unless a failed open of the same database is recent
/// (PostgreSQL, [`CONNECT_BACKOFF`]); a failed PostgreSQL open starts the
/// back-off. Shared by the writer and the readers (code review L2).
fn open_with_backoff(
    retry_at: &Mutex<Option<Backoff>>,
    postgres: bool,
    open: impl FnOnce() -> Result<Store>,
) -> Result<Store> {
    {
        let retry_at = retry_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(b) = retry_at
            .as_ref()
            .filter(|b| std::time::Instant::now() < b.until)
        {
            return Err(Error::Store(format!(
                "the mail store's database could not be opened a moment ago ({}); try again \
                 in a moment",
                b.error
            )));
        }
    }
    // The lock is not held while connecting: a reader's connect never waits
    // for the writer's.
    let opened = open();
    let mut retry_at = retry_at
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match &opened {
        Ok(_) => *retry_at = None,
        Err(e) if postgres => {
            *retry_at = Some(Backoff {
                until: std::time::Instant::now() + CONNECT_BACKOFF,
                error: e.to_string(),
            });
        }
        Err(_) => {}
    }
    opened
}

/// Waits at most [`STORE_TURN_WAIT`] for a permit of `slots`.
async fn store_turn(slots: Arc<Semaphore>) -> Result<tokio::sync::OwnedSemaphorePermit> {
    match tokio::time::timeout(STORE_TURN_WAIT, slots.acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(Error::Internal("store gate closed".into())),
        Err(_) => Err(Error::Busy(
            "the mail store's database is busy; try again in a moment".into(),
        )),
    }
}

/// A random start for an engine's change markers (`Inner::changes_base`),
/// from the system's random source. Kept below 2^62, so the counts added to it
/// do not wrap within an engine's life. Without a random source it starts at
/// zero, which tells nothing either.
fn random_changes_base() -> u64 {
    use ring::rand::{generate, SystemRandom};
    generate::<[u8; 8]>(&SystemRandom::new()).map_or(0, |r| u64::from_le_bytes(r.expose()) >> 2)
}

impl Db {
    fn new(location: StoreLocation) -> Self {
        let location = Arc::new(location);
        let retry_at = Arc::new(Mutex::new(None));
        let readers = match &*location {
            StoreLocation::File(_) => true,
            StoreLocation::InMemory => false,
            #[cfg(feature = "postgres")]
            StoreLocation::Postgres(_) => true,
        }
        .then(|| {
            Arc::new(Readers {
                location: location.clone(),
                slots: Arc::new(Semaphore::new(MAX_READERS)),
                idle: Mutex::new(Vec::new()),
                retry_at: retry_at.clone(),
            })
        });
        let gate = location
            .opens_postgres()
            .then(|| Arc::new(Semaphore::new(1)));
        Self {
            location,
            store: Arc::new(Mutex::new(None)),
            readers,
            id: Arc::new(std::sync::OnceLock::new()),
            retry_at,
            gate,
        }
    }

    /// Opens the writer now (when the engine is created). PostgreSQL work
    /// runs on a plain thread of its own: the caller may be an async worker.
    fn open_now(&self) -> Result<()> {
        std::thread::scope(|s| match s.spawn(|| self.writer().map(drop)).join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        })
    }

    /// The writer, opened (and on PostgreSQL connected again) as needed.
    fn writer(&self) -> Result<std::sync::MutexGuard<'_, Option<Store>>> {
        let mut guard = recover_writer(&self.store);
        if guard.as_mut().is_some_and(|s| !s.usable(IDLE_CHECK)) {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(self.open_store()?);
        }
        Ok(guard)
    }

    /// Opens (and migrates) the store, remembering its identifier. After a
    /// failed open, fails at once for [`CONNECT_BACKOFF`] (PostgreSQL).
    fn open_store(&self) -> Result<Store> {
        let mut id = None;
        let store = open_with_backoff(&self.retry_at, self.location.opens_postgres(), || {
            let store = open_store(&self.location)?;
            id = Some(store.store_id()?);
            Ok(store)
        })?;
        // Only the first open of this `Db` sets it; one `Db` is one database.
        if let Some(id) = id {
            let _ = self.id.set(id);
        }
        Ok(store)
    }

    /// The store's identifier, opening the store if it is not open yet.
    fn store_id(&self) -> Result<String> {
        if let Some(id) = self.id.get() {
            return Ok(id.clone());
        }
        self.open_now()?;
        self.id
            .get()
            .cloned()
            .ok_or_else(|| Error::Internal("store opened without an identifier".into()))
    }

    /// Runs `f` with the writer connection on the blocking thread pool.
    pub(crate) async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> Result<T> + Send + 'static,
    {
        let db = self.clone();
        let turn = match &self.gate {
            Some(gate) => Some(store_turn(gate.clone()).await?),
            None => None,
        };
        blocking(move || {
            let _turn = turn;
            let mut guard = db.writer()?;
            let result = match guard.as_mut() {
                Some(store) => f(store),
                None => Err(Error::Internal("store not open".into())),
            };
            // PostgreSQL: a broken connection, or a transaction left open
            // (a forgotten guard), is replaced at the next call.
            if guard.as_ref().is_some_and(Store::needs_replacing) {
                *guard = None;
            }
            result
        })
        .await
    }

    /// Runs `f` in one read transaction (one consistent snapshot) on a read-only
    /// connection, or on the writer for an in-memory database.
    pub(crate) async fn read<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
    {
        self.read_waiting(None, f).await
    }

    /// [`Db::read`], waiting at most `wait` for a reader connection, then
    /// failing as busy (`Error::Busy`): for a read that can be asked again
    /// (a search), so it never queues behind the others for long.
    pub(crate) async fn read_within<T, F>(&self, wait: Duration, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
    {
        self.read_waiting(Some(wait), f).await
    }

    async fn read_waiting<T, F>(&self, wait: Option<Duration>, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T> + Send + 'static,
    {
        let Some(readers) = self.readers.clone() else {
            return self.call(move |s| s.read(f)).await;
        };
        // Make sure the writer has created and migrated the file (or the
        // schema), once: afterwards a read never waits for the writer.
        if self.id.get().is_none() {
            self.call(|_| Ok(())).await?;
        }
        let permit = if let Some(wait) = wait {
            match tokio::time::timeout(wait, readers.slots.clone().acquire_owned()).await {
                Ok(Ok(permit)) => permit,
                Ok(Err(_)) => return Err(Error::Internal("reader pool closed".into())),
                Err(_) => {
                    return Err(Error::Busy(
                        "the mail store is busy; try again in a moment".into(),
                    ))
                }
            }
        } else if self.gate.is_some() {
            store_turn(readers.slots.clone()).await?
        } else {
            readers
                .slots
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::Internal("reader pool closed".into()))?
        };
        blocking(move || {
            // The idle list only holds connections between reads: a panic
            // while it was locked leaves it whole.
            let reused = readers
                .idle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop();
            // PostgreSQL: one that broke or sat idle and no longer answers
            // is dropped; a new one is connected.
            let reused = reused.and_then(|mut s| s.usable(IDLE_CHECK).then_some(s));
            let store = match reused {
                Some(store) => store,
                None => {
                    open_with_backoff(&readers.retry_at, readers.location.is_postgres(), || {
                        open_reader(&readers.location)
                    })?
                }
            };
            let result = store.read(f);
            // At most MAX_READERS exist (the permits), so the idle list is
            // bounded. A broken one is dropped (PostgreSQL).
            if !store.needs_replacing() {
                readers
                    .idle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(store);
            }
            drop(permit);
            result
        })
        .await
    }

    /// Whether reads use separate read-only connections (tests).
    #[cfg(test)]
    pub(crate) fn has_readers(&self) -> bool {
        self.readers.is_some()
    }
}

impl StoreLocation {
    fn is_postgres(&self) -> bool {
        match self {
            Self::File(_) | Self::InMemory => false,
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => true,
        }
    }

    /// Whether the store opened here is on PostgreSQL: also an in-memory
    /// one in tests run with `WEMAILIT_TEST_ENGINE_PG=1`.
    fn opens_postgres(&self) -> bool {
        #[cfg(all(test, feature = "postgres"))]
        if matches!(self, Self::InMemory) && crate::store::test_engines_on_postgres() {
            return true;
        }
        self.is_postgres()
    }
}

fn open_store(location: &StoreLocation) -> Result<Store> {
    match location {
        StoreLocation::File(path) => Store::open(path),
        #[cfg(all(test, feature = "postgres"))]
        StoreLocation::InMemory if crate::store::test_engines_on_postgres() => {
            Store::open_test_postgres("engine")
        }
        StoreLocation::InMemory => Store::open_in_memory(),
        #[cfg(feature = "postgres")]
        StoreLocation::Postgres(config) => Store::open_postgres(config),
    }
}

/// A read-only connection beside the writer (file and PostgreSQL stores).
fn open_reader(location: &StoreLocation) -> Result<Store> {
    match location {
        StoreLocation::File(path) => Store::open_reader(path),
        StoreLocation::InMemory => Err(Error::Internal(
            "an in-memory store has no reader connections".into(),
        )),
        #[cfg(feature = "postgres")]
        StoreLocation::Postgres(config) => Store::open_postgres_reader(config),
    }
}

// ----------------------------------------------------------- account gates

/// Per-account coordination (see the module docs).
#[derive(Debug)]
struct Gate {
    /// Shared by operations on the account; exclusive for its removal.
    life: Arc<RwLock<()>>,
    /// One sync (or Sent-folder save) at a time.
    sync: Arc<tokio::sync::Mutex<()>>,
    /// Body downloads of this account.
    bodies: Arc<Semaphore>,
    /// Set when the account is being removed.
    removing: watch::Sender<bool>,
    /// How many mail actions and Sent-folder saves wait for the sync lock now:
    /// a background sync holding it gives way while any does
    /// ([`OwnerHandle::sync_account_in_background`]). A count, not a bump, so a
    /// wait that ended before a background sync took the lock never ends it.
    lock_waiters: watch::Sender<usize>,
    /// Bumped when the account's IMAP password or servers change: a watcher
    /// signed in with the old ones ends and starts again
    /// ([`OwnerHandle::watch_inbox`]).
    settings: watch::Sender<u64>,
    /// When the engine's own connections last changed the account's mail
    /// on the server: its watcher's change reports say so.
    activity: Arc<crate::watch::Activity>,
}

/// Longest wait for an engine-wide display slot ([`EngineLimits::max_html_renders`]).
const HTML_SLOT_WAIT: Duration = Duration::from_secs(1);

/// How long past [`EngineLimits::html_time_budget`] a display call waits for
/// the sanitiser, which checks the deadline itself and stops.
const HTML_WAIT_GRACE: Duration = Duration::from_secs(1);

/// What a sanitisation that timed out costs of the owner's display budget
/// ([`EngineLimits::html_render_burst`]), the one taken to start it included.
/// It held a display slot for the whole budget (and with a worker process the
/// kill grace), about three seconds, where an ordinary message holds one for a
/// few milliseconds: at the default refill of one per second, someone opening
/// only messages that time out holds one slot about a third of the time, not
/// all of the time, so two people cannot keep all four slots taken.
pub(crate) const TIMED_OUT_RENDER_COST: u32 = 10;

/// What a finished sanitisation does with its outcome: remembers it, and if
/// it timed out (it held its slot for the whole budget) charges the owner
/// [`TIMED_OUT_RENDER_COST`] starts of the display budget in all (one was
/// taken to start it).
fn remember_html_outcome(
    cache: Arc<HtmlCache>,
    starts: Arc<Mutex<RateLimiter>>,
    owner: OwnerId,
    id: MessageId,
    version: crate::html_cache::Version,
    epoch: u64,
) -> impl FnOnce(&HtmlOutcome) + Send + 'static {
    move |outcome| {
        if matches!(outcome, HtmlOutcome::NotShown(HtmlProblem::TimedOut)) {
            starts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .charge(&owner, TIMED_OUT_RENDER_COST - 1, Instant::now());
        }
        cache.put(&owner, id, version, epoch, outcome);
    }
}

/// One running sanitisation of an owner; the count goes down when dropped.
struct HtmlRunning {
    map: Arc<Mutex<HashMap<OwnerId, usize>>>,
    owner: OwnerId,
}

impl HtmlRunning {
    /// Counts one more sanitisation of `owner`, unless `max` are running.
    fn claim(
        map: &Arc<Mutex<HashMap<OwnerId, usize>>>,
        owner: &OwnerId,
        max: usize,
    ) -> Option<Self> {
        let mut running = map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = running.entry(owner.clone()).or_insert(0);
        if *n >= max {
            if *n == 0 {
                running.remove(owner);
            }
            return None;
        }
        *n += 1;
        Some(Self {
            map: map.clone(),
            owner: owner.clone(),
        })
    }
}

impl Drop for HtmlRunning {
    fn drop(&mut self) {
        let mut running = self
            .map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = running.get_mut(&self.owner) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                running.remove(&self.owner);
            }
        }
    }
}

/// Per-owner token buckets for credential checks.
#[derive(Debug)]
struct RateLimiter {
    burst: u32,
    interval: Duration,
    buckets: HashMap<OwnerId, Bucket>,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: u32,
    /// When `tokens` was last brought up to date.
    at: Instant,
}

impl RateLimiter {
    fn new(burst: u32, interval: Duration) -> Self {
        Self {
            burst,
            interval,
            buckets: HashMap::new(),
        }
    }

    fn refill(burst: u32, interval: Duration, bucket: Bucket, now: Instant) -> Bucket {
        let elapsed = now.saturating_duration_since(bucket.at);
        let steps = elapsed.as_nanos() / interval.as_nanos().max(1);
        if steps == 0 {
            return bucket;
        }
        let tokens = u128::from(bucket.tokens)
            .saturating_add(steps)
            .min(u128::from(burst));
        let tokens = u32::try_from(tokens).unwrap_or(burst);
        let at = if tokens >= burst {
            now
        } else {
            u32::try_from(steps)
                .ok()
                .and_then(|s| interval.checked_mul(s))
                .and_then(|d| bucket.at.checked_add(d))
                .unwrap_or(now)
        };
        Bucket { tokens, at }
    }

    /// Takes one check of `owner` if one is available.
    fn try_take(&mut self, owner: &OwnerId, now: Instant) -> bool {
        let (burst, interval) = (self.burst, self.interval);
        // Owners whose bucket is full again are as good as new: forget them, so
        // the map only holds owners that checked recently.
        self.buckets
            .retain(|_, b| Self::refill(burst, interval, *b, now).tokens < burst);
        let bucket = self.buckets.get(owner).map_or(
            Bucket {
                tokens: burst,
                at: now,
            },
            |b| Self::refill(burst, interval, *b, now),
        );
        if bucket.tokens == 0 {
            self.buckets.insert(owner.clone(), bucket);
            return false;
        }
        self.buckets.insert(
            owner.clone(),
            Bucket {
                tokens: bucket.tokens - 1,
                ..bucket
            },
        );
        true
    }

    /// Takes up to `n` more of `owner`'s tokens (down to none): a cost found
    /// out after the call that [`RateLimiter::try_take`] already admitted.
    fn charge(&mut self, owner: &OwnerId, n: u32, now: Instant) {
        let (burst, interval) = (self.burst, self.interval);
        let bucket = self.buckets.get(owner).map_or(
            Bucket {
                tokens: burst,
                at: now,
            },
            |b| Self::refill(burst, interval, *b, now),
        );
        self.buckets.insert(
            owner.clone(),
            Bucket {
                tokens: bucket.tokens.saturating_sub(n),
                ..bucket
            },
        );
    }

    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.buckets.len()
    }
}

#[derive(Debug)]
struct Inner {
    db: Db,
    secrets: Arc<dyn SecretStore>,
    connector: Connector,
    smtp: SmtpConnector,
    /// The filter service (ManageSieve) of the accounts' mail hosts, over the
    /// same dialer as IMAP and SMTP ([`crate::filters`]).
    sieve: crate::managesieve::ManageSieveConnector,
    /// The calendar and contacts service (DAV) of the accounts' mail hosts,
    /// over the same dialer ([`crate::dav`]).
    dav: crate::dav::client::DavConnector,
    /// Accounts with a DAV discovery or sync running (one each), or whose
    /// mail host is being changed; how to cancel it and see it end.
    dav_busy: Mutex<HashMap<AccountId, dav::DavRun>>,
    /// Contacts syncs, running or ended, per owner and account
    /// ([`crate::contacts`]).
    contacts_runs: Mutex<HashMap<(OwnerId, AccountId), contacts::ContactsRun>>,
    /// One contacts sync per owner at a time: several accounts sync one
    /// after another, never at once ([`crate::contacts`]).
    contacts_turns: Mutex<HashMap<OwnerId, Arc<tokio::sync::Mutex<()>>>>,
    /// Calendar syncs, running or ended, per owner and account
    /// ([`crate::calendar`]). They take the owner's contacts turn.
    calendar_runs: Mutex<HashMap<(OwnerId, AccountId), calendar::CalendarRun>>,
    /// Invitations being added as an own copy now (Add To My Calendar Only),
    /// per owner, account and invitation `UID`: a second request at once is
    /// refused, so one Add makes one copy (review L3).
    invitations_adding: Mutex<HashSet<(OwnerId, AccountId, String)>>,
    /// Fetches calendars subscribed by address ([`crate::calendar_feed`]);
    /// replaced only by tests.
    feeds: std::sync::RwLock<Arc<crate::calendar_feed::FeedFetcher>>,
    /// Owners with a subscription being fetched: one fetch per person at
    /// a time ([`calendar_subscribe`]).
    feed_turns: Mutex<HashSet<OwnerId>>,
    /// Limits on the fetches a person asks for and on reading calendar
    /// files ([`calendar_subscribe::FeedLimits`]).
    feed_limits: calendar_subscribe::FeedLimits,
    /// Limits on looking up mail settings from an address
    /// ([`mail_settings::LookupLimits`]).
    lookup_limits: mail_settings::LookupLimits,
    /// Owners with a search on the mail server running: one per person at a
    /// time ([`server_search`]).
    server_search_turns: Mutex<HashSet<OwnerId>>,
    /// Calendar files read for an import, per owner, until imported or
    /// [`crate::calendar::subscribe::IMPORT_KEEP_SECS`] old
    /// ([`calendar_import`]).
    imports: Mutex<HashMap<OwnerId, Vec<calendar_import::PendingImport>>>,
    /// Events queries running, per owner
    /// ([`crate::calendar::RANGES_PER_OWNER`] each) and in all
    /// ([`crate::calendar::RANGES_ENGINE_WIDE`]).
    range_turns: Mutex<HashMap<OwnerId, Arc<Semaphore>>>,
    range_slots: Arc<Semaphore>,
    /// Event searches running in all
    /// ([`crate::calendar::search::SEARCHES_ENGINE_WIDE`], fewer than the
    /// reader connections, so searches never take every reader).
    search_slots: Arc<Semaphore>,
    /// Calendar exports being made in all
    /// ([`crate::calendar::export::EXPORTS_ENGINE_WIDE`]: with the searches,
    /// fewer than the reader connections).
    export_slots: Arc<Semaphore>,
    /// Accounts whose filters are being saved (one save per account at once).
    filter_saves: Mutex<HashSet<AccountId>>,
    /// Owners with an Apply To Mail Already Here (count or apply) running:
    /// one each ([`FilterApplyClaim`]).
    filter_applies: Mutex<HashSet<OwnerId>>,
    /// Such runs of the whole engine
    /// ([`crate::filter_apply::SCANS_ENGINE_WIDE`]).
    apply_slots: Arc<Semaphore>,
    /// The longest a filters read or save may take ([`FILTERS_TIME`];
    /// shorter in tests).
    filters_time: Duration,
    /// How Detect Settings connects ([`Engine::detect_mailcow`]); test
    /// listeners only with `test-support`.
    detect: crate::detect::DetectSetup,
    /// Detect Settings running now, at most
    /// [`crate::detect::MAX_RUNNING_DETECTIONS`], whoever asks.
    detect_slots: Arc<Semaphore>,
    /// Every account added counts as made for a Mailcow server
    /// ([`TestHooks::with_mailcow_accounts`]); always `false` without
    /// `test-support`.
    test_mailcow_accounts: bool,
    limits: EngineLimits,
    /// Whether client errors may say why a connection failed (desktop policy).
    detailed_connect_errors: bool,
    /// Gates of accounts with operations in progress; dropped when unused.
    gates: Mutex<HashMap<AccountId, Arc<Gate>>>,
    /// Body downloads of the whole engine.
    body_fetches: Arc<Semaphore>,
    /// HTML sanitising of the whole engine ([`OwnerHandle::render_html`]).
    html_renders: Arc<Semaphore>,
    /// Sanitisations running per owner ([`EngineLimits::max_html_renders_per_owner`]).
    html_running: Arc<Mutex<HashMap<OwnerId, usize>>>,
    /// Sanitisations started per owner ([`EngineLimits::html_render_burst`]);
    /// shared with the work so that a time-out is charged when it is known.
    html_starts: Arc<Mutex<RateLimiter>>,
    /// Outcomes of recent sanitisations ([`HtmlCache`]).
    html_cache: Arc<HtmlCache>,
    /// Where sanitising runs ([`EngineOptions::html_worker`]).
    html_worker: HtmlWorker,
    /// Mail-server connections, engine-wide and per owner.
    connections: Arc<ConnectionLimiter>,
    /// Connections of password checks ([`Engine::verify_login`]), apart from
    /// `connections`.
    verify_connections: Arc<ConnectionLimiter>,
    /// Connections of Inbox watchers ([`OwnerHandle::watch_inbox`]), apart
    /// from `connections`; never waited for.
    watch_connections: Arc<ConnectionLimiter>,
    /// Whether each account's last sync found the `IDLE` capability (absent:
    /// no sync since the engine started, or its servers changed).
    idle_offered: Mutex<HashMap<AccountId, bool>>,
    /// Credential checks per owner.
    checks: Mutex<RateLimiter>,
    /// Idempotency keys whose send runs in this process.
    sends_in_flight: Mutex<HashSet<(AccountId, String)>>,
    /// Drafts being saved, and when large ones were last saved
    /// ([`drafts`]).
    drafts: drafts::DraftState,
    /// Syncs that changed stored mail, per account ([`OwnerHandle::change_marker`]).
    changes: Mutex<HashMap<AccountId, u64>>,
    /// Load Images: the picture fetcher, the loads kept per owner and
    /// message, the owners with a load running, the engine-wide load slots
    /// and each owner's picture requests per minute (see
    /// [`crate::remote_images`]).
    pictures: Arc<crate::remote_images::Fetcher>,
    kept_loads: crate::remote_images::KeptLoads,
    /// What each folder said about keeping keywords (tags, D8).
    keyword_rules: tags::KeywordRulesMemory,
    load_claims: crate::remote_images::LoadClaims,
    load_slots: Arc<Semaphore>,
    picture_budget: crate::remote_images::OwnerBudget,
    /// Where this engine's change markers start: random, so a marker of a
    /// restarted host differs from the one a window saw before, and a marker
    /// tells nothing (not when the host started). Fixed for the engine's life.
    changes_base: u64,
}

/// The longest a filters read or save may take, from the first connection
/// attempt to the end.
const FILTERS_TIME: Duration = Duration::from_secs(120);

/// A session with an account's filter service, or why there is none.
enum SieveOpen {
    /// No usable filter service ([`crate::filters::FiltersState::Unavailable`]).
    Unavailable,
    /// The sign-in was refused ([`crate::filters::FiltersState::SignInRefused`]).
    SignInRefused,
    /// Signed in; the permit counts the connection until both are dropped.
    Ready(
        Box<crate::managesieve::ManageSieveSession>,
        crate::net::ConnectionPermit,
    ),
}

/// One save of an account's filters at a time; released when dropped.
struct FilterSaveClaim {
    inner: Arc<Inner>,
    id: AccountId,
}

impl FilterSaveClaim {
    fn take(inner: &Arc<Inner>, id: AccountId) -> Result<Self> {
        let mut saves = inner
            .filter_saves
            .lock()
            .map_err(|_| Error::Internal("filter save lock poisoned".into()))?;
        if !saves.insert(id) {
            return Err(Error::Busy(
                "The filters of this account are being saved; try again in a moment".into(),
            ));
        }
        Ok(Self {
            inner: inner.clone(),
            id,
        })
    }
}

impl Drop for FilterSaveClaim {
    fn drop(&mut self) {
        if let Ok(mut saves) = self.inner.filter_saves.lock() {
            saves.remove(&self.id);
        }
    }
}

/// One Apply To Mail Already Here (count or apply) per owner at a time, and
/// one of the engine's few slots for them; released when dropped.
struct FilterApplyClaim {
    inner: Arc<Inner>,
    owner: OwnerId,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

impl FilterApplyClaim {
    fn take(inner: &Arc<Inner>, owner: &OwnerId) -> Result<Self> {
        let mut running = inner
            .filter_applies
            .lock()
            .map_err(|_| Error::Internal("filter apply lock poisoned".into()))?;
        if running.contains(owner) {
            return Err(Error::Busy(
                "Another check of the mail already here is running; try again in a moment".into(),
            ));
        }
        let slot = inner.apply_slots.clone().try_acquire_owned().map_err(|_| {
            Error::Busy(
                "Many checks of mail already here are running; try again in a moment".into(),
            )
        })?;
        running.insert(owner.clone());
        Ok(Self {
            inner: inner.clone(),
            owner: owner.clone(),
            _slot: slot,
        })
    }
}

impl Drop for FilterApplyClaim {
    fn drop(&mut self) {
        if let Ok(mut running) = self.inner.filter_applies.lock() {
            running.remove(&self.owner);
        }
    }
}

/// A counted reference to an account's gate. The gate is dropped from the map when
/// its last user is gone, so the map only holds accounts in use.
struct GateRef {
    inner: Arc<Inner>,
    id: AccountId,
    gate: Arc<Gate>,
}

/// Counts one waiter for an account's sync lock ([`Gate::lock_waiters`]) while
/// it lives.
struct LockWaiter(Arc<Gate>);

impl LockWaiter {
    fn new(gate: Arc<Gate>) -> Self {
        gate.lock_waiters.send_modify(|n| *n += 1);
        Self(gate)
    }
}

impl Drop for LockWaiter {
    fn drop(&mut self) {
        self.0
            .lock_waiters
            .send_modify(|n| *n = n.saturating_sub(1));
    }
}

impl Drop for GateRef {
    fn drop(&mut self) {
        if let Ok(mut gates) = self.inner.gates.lock() {
            // Clones are only made under this lock, so 2 (the map and us) is exact.
            if gates
                .get(&self.id)
                .is_some_and(|g| Arc::ptr_eq(g, &self.gate) && Arc::strong_count(g) == 2)
            {
                gates.remove(&self.id);
            }
        }
    }
}

/// How an operation takes part in an account's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Shared with other operations; ends when the account is removed.
    Shared,
    /// Like `Shared`, and exclusive among syncs and Sent-folder saves; refused as
    /// busy if one is running.
    Sync,
    /// Like `Sync`, and gives way: it ends as busy as soon as work that waits
    /// for the sync lock (`SyncWait`, `SyncWaitFor`) arrives (background sync).
    Background,
    /// Like `Sync`, but waits for the running one (the Sent-folder save).
    SyncWait,
    /// Like `SyncWait`, but waits at most this long, then fails as busy (mail
    /// actions: a change must not interleave with a sync of the same account).
    SyncWaitFor(Duration),
    /// Shared, and never cut short: SMTP submission, where stopping half-way would
    /// leave the outcome unknown. Removal waits for it.
    Uninterruptible,
}

/// An account, read under its gate, and the locks that keep it valid. Field order
/// matters: the locks are released before the gate reference is dropped.
struct AccountAccess {
    account: Account,
    removing: watch::Receiver<bool>,
    /// For `Access::Background`: the number of waiters for the sync lock.
    yielding: Option<watch::Receiver<usize>>,
    _sync: Option<OwnedMutexGuard<()>>,
    _life: OwnedRwLockReadGuard<()>,
    gate: GateRef,
}

impl AccountAccess {
    /// Runs `work`, ending it with [`Error::NotFound`] as soon as the account is
    /// being removed.
    async fn interruptible<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        cancel_on_removal(self.removing.clone(), self.account.id, work).await
    }
}

/// Marks an idempotency key as being sent in this process; unmarks it on drop.
struct InFlight {
    inner: Arc<Inner>,
    entry: (AccountId, String),
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Ok(mut set) = self.inner.sends_in_flight.lock() {
            set.remove(&self.entry);
        }
    }
}

enum KeyClaim {
    /// First use of the key: send, holding the claim.
    New(InFlight),
    /// Already sent: the earlier outcome.
    Replay(SendOutcome),
}

/// Whether a scope restricted to the IMAP fingerprint `only` (if any), and
/// without the accounts `hidden` (if any), sees `account`.
fn visible(only: Option<&str>, hidden: Option<&[AccountId]>, account: &Account) -> bool {
    only.is_none_or(|only| account.config.imap.fingerprint() == only)
        && hidden.is_none_or(|hidden| !hidden.contains(&account.id))
}

/// Whether two host names name the same server: the same name, ignoring case
/// and a trailing dot. A changed port or security is the same server. Server
/// Settings ([`OwnerHandle::update_servers`]) removes the downloaded mail when
/// the IMAP host is not the same; the desktop app asks before the saved
/// passwords are offered to an IMAP or SMTP host that is not the same.
pub fn same_host(a: &str, b: &str) -> bool {
    let clean = |h: &str| h.trim().trim_end_matches('.').to_ascii_lowercase();
    clean(a) == clean(b)
}

fn account_not_found(id: AccountId) -> Error {
    Error::NotFound {
        what: "account",
        id: id.0,
    }
}

fn folder_not_found(id: FolderId) -> Error {
    Error::NotFound {
        what: "folder",
        id: id.0,
    }
}

fn message_not_found(id: MessageId) -> Error {
    Error::NotFound {
        what: "message",
        id: id.0,
    }
}

/// How a message's HTML is prepared for display ([`crate::pictures`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameMode {
    /// Embedded pictures within [`EngineLimits::max_html_image_size`] and
    /// [`EngineLimits::max_html_images_total`].
    Normal,
    /// No embedded picture at all (Junk, until Show Pictures Sent Inside).
    Held,
    /// Show Large Pictures: embedded pictures up to
    /// [`crate::pictures::LARGE_PICTURE_BYTES`] each and
    /// [`crate::pictures::LARGE_PICTURES_TOTAL`] together, with the worker's
    /// memory grown to match (never remembered).
    Large,
}

impl FrameMode {
    /// The sanitiser's limits and the worker's memory for this mode.
    pub(crate) fn limits(self, engine: &EngineLimits) -> (HtmlLimits, u64) {
        let mut limits = engine.html_limits();
        let mut memory = engine.html_worker_memory;
        match self {
            Self::Normal => {}
            Self::Held => {
                limits.max_image_bytes = 0;
                limits.max_images_total = 0;
            }
            Self::Large => {
                let before = limits.max_images_total;
                limits.max_image_bytes = limits
                    .max_image_bytes
                    .max(crate::pictures::LARGE_PICTURE_BYTES);
                limits.max_images_total = limits
                    .max_images_total
                    .max(crate::pictures::LARGE_PICTURES_TOTAL);
                let more =
                    (limits.max_images_total.saturating_sub(before) as u64).saturating_mul(10);
                memory = memory
                    .saturating_add(more)
                    .min(EngineLimits::MAX_HTML_WORKER_MEMORY);
            }
        }
        (limits, memory)
    }
}

/// A complete message, from the body cache or just downloaded (then also parsed).
enum Loaded {
    Cached(Vec<u8>),
    Downloaded(Vec<u8>, ParsedMessage),
}

/// Completes when the account is marked as being removed.
async fn removal(mut removing: watch::Receiver<bool>) {
    loop {
        if *removing.borrow_and_update() {
            return;
        }
        if removing.changed().await.is_err() {
            // The gate is gone; it cannot signal anything any more.
            std::future::pending::<()>().await;
        }
    }
}

async fn cancel_on_removal<T>(
    removing: watch::Receiver<bool>,
    id: AccountId,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        () = removal(removing) => Err(account_not_found(id)),
        result = work => result,
    }
}

/// Refuses a folder list that cannot be complete: without INBOX (an empty or cut
/// off `LIST` that still ended with OK) or with too many folders. Replacing the
/// local list with it would delete local folders, messages and cached bodies.
fn check_folder_list(remote: &[RemoteFolder]) -> Result<()> {
    if remote.len() > MAX_FOLDERS {
        return Err(too_many_folders());
    }
    if !remote.iter().any(|f| f.role == Some(FolderRole::Inbox)) {
        return Err(Error::protocol(
            "the server's folder list has no INBOX; the local folders were kept",
        ));
    }
    Ok(())
}

/// The size a draft counts against [`EngineLimits::max_draft_size`]: subject,
/// text, HTML, the attachments' content and the pictures in the text.
fn draft_size(draft: &Draft) -> usize {
    draft
        .attachments
        .iter()
        .fold(draft.text.len() + draft.subject.len(), |n, a| {
            n.saturating_add(a.data.len())
        })
        .saturating_add(draft.html.as_ref().map_or(0, String::len))
        .saturating_add(crate::compose::pictures::pictures_size(&draft.pictures))
}

/// Checks a draft against the per-message limits before anything is contacted.
fn check_draft(draft: &Draft, limits: &EngineLimits) -> Result<()> {
    let recipients = draft.to.len() + draft.cc.len() + draft.bcc.len();
    if recipients > limits.max_recipients {
        return Err(Error::InvalidDraft {
            field: "recipients",
            reason: format!(
                "{recipients} recipients; at most {} are allowed",
                limits.max_recipients
            ),
        });
    }
    if !draft.forward_attachments.is_empty() && !matches!(draft.link, Some(DraftLink::Forward(_))) {
        return Err(Error::InvalidDraft {
            field: "forward_attachments",
            reason: "the original's attachments can only be sent along with a forward".into(),
        });
    }
    if !draft.kept_attachments.is_empty() && draft.saved_copy.is_none() {
        return Err(Error::InvalidDraft {
            field: "kept_attachments",
            reason: "files can only be kept from a saved copy of the draft".into(),
        });
    }
    if !draft.kept_pictures.is_empty() && draft.saved_copy.is_none() {
        return Err(Error::InvalidDraft {
            field: "kept_pictures",
            reason: "pictures can only be kept from a saved copy of the draft".into(),
        });
    }
    crate::compose::pictures::check_pictures(draft)?;
    if !crate::compose::duplicate_places(&draft.kept_attachments).is_empty() {
        return Err(Error::InvalidDraft {
            field: "kept_attachments",
            reason: "a file of the saved draft is listed twice".into(),
        });
    }
    let count = draft
        .attachments
        .len()
        .saturating_add(draft.forward_attachments.len())
        .saturating_add(draft.kept_attachments.len());
    if count > limits.max_attachments {
        return Err(Error::InvalidDraft {
            field: "attachments",
            reason: format!(
                "{count} attachments; at most {} are allowed",
                limits.max_attachments
            ),
        });
    }
    let twice = crate::compose::duplicate_places(&draft.forward_attachments);
    if !twice.is_empty() {
        return Err(Error::ForwardRefused(
            twice
                .into_iter()
                .map(|place| (place, crate::compose::ForwardProblem::Duplicate))
                .collect(),
        ));
    }
    if let Some(a) = draft
        .attachments
        .iter()
        .find(|a| a.data.len() > limits.max_attachment_size)
    {
        return Err(Error::InvalidDraft {
            field: "attachments.data",
            reason: format!(
                "an attachment of {} bytes exceeds the limit of {} bytes",
                a.data.len(),
                limits.max_attachment_size
            ),
        });
    }
    let size = draft_size(draft);
    if size > limits.max_draft_size {
        return Err(Error::InvalidDraft {
            field: "draft",
            reason: format!(
                "the message is {size} bytes; at most {} are allowed",
                limits.max_draft_size
            ),
        });
    }
    Ok(())
}

// ------------------------------------------------------------------ the engine

/// Handle to the mail engine. Cheap to clone; clones share state.
///
/// The engine itself only offers start-up and information calls; mail operations
/// run through an [`OwnerHandle`] from [`Engine::for_owner`].
#[derive(Debug, Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// [`Engine::require_public`]: the hosts stay held to public addresses until
/// this is dropped.
#[derive(Debug)]
pub struct PublicOnlyHold {
    dialer: crate::net::Dialer,
    hosts: Vec<String>,
}

impl Drop for PublicOnlyHold {
    fn drop(&mut self) {
        self.dialer.release_public(&self.hosts);
    }
}

impl Engine {
    /// Creates an **ephemeral** engine: an in-memory mail store and an in-memory
    /// secret store, with the default [`EngineLimits`] and the `server`
    /// [`ConnectPolicy`]. Nothing survives the process. Use [`Engine::open`] for a
    /// persistent store or another policy.
    pub fn new() -> Self {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            Connector::default(),
            SmtpConnector::default(),
            None,
            EngineLimits::default(),
            HtmlWorker::InProcess,
            crate::remote_images::Fetcher::default(),
        )
    }

    /// Opens an engine with the given store, secret store, limits and connect
    /// policy. The store is opened and migrated immediately.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] for invalid limits, [`Error::Store`] if the
    /// database cannot be opened or migrated.
    #[allow(clippy::too_many_lines)] // one field per part of the engine, each test hook beside it
    pub fn open(options: EngineOptions) -> Result<Self> {
        options.limits.validate()?;
        let db = Db::new(options.store);
        db.open_now()?;
        // One dialer shared by IMAP and SMTP, so `set_policy` changes both.
        #[cfg(feature = "test-support")]
        let dialer = match options.test_hooks.mail_names.clone() {
            Some(names) => {
                Dialer::with_resolver(options.policy, crate::net::Resolver::Table(names))
            }
            None => Dialer::new(options.policy),
        };
        #[cfg(feature = "test-support")]
        let dialer = match options.test_hooks.mailcow_ports {
            Some((imap, smtp)) => dialer.with_mailcow_test_ports(imap, smtp),
            None => dialer,
        };
        #[cfg(not(feature = "test-support"))]
        let dialer = Dialer::new(options.policy);
        let connector = Connector::default().with_dialer(dialer.clone());
        let sieve = crate::managesieve::ManageSieveConnector::with_dialer(dialer.clone());
        let smtp = SmtpConnector::default().with_dialer(dialer);
        #[cfg(feature = "test-support")]
        let pictures = crate::remote_images::Fetcher::for_tests(
            options.test_hooks.tls.clone(),
            crate::net::Resolver::default(),
            options.test_hooks.picture_loopback_port,
        );
        #[cfg(feature = "test-support")]
        let sieve = match options.test_hooks.sieve_port {
            Some(port) => sieve.with_sieve_port(port),
            None => sieve,
        };
        #[cfg(feature = "test-support")]
        let feeds = crate::calendar_feed::FeedFetcher::for_tests(
            options.test_hooks.tls.clone(),
            options
                .test_hooks
                .feed_names
                .clone()
                .map_or_else(crate::net::Resolver::default, crate::net::Resolver::Table),
            options.test_hooks.feed_loopback_port,
        );
        #[cfg(feature = "test-support")]
        let feed_budget = options.test_hooks.feed_budget;
        #[cfg(feature = "test-support")]
        let dav_hooks = (options.test_hooks.tls.clone(), options.test_hooks.dav_port);
        #[cfg(feature = "test-support")]
        let filters_time = options.test_hooks.filters_time;
        #[cfg(feature = "test-support")]
        let mailcow_accounts = options.test_hooks.mailcow_accounts;
        #[cfg(feature = "test-support")]
        let detect_names = options.test_hooks.mail_names.clone();
        #[cfg(feature = "test-support")]
        let detect_setup = options.test_hooks.detect_ports.map(|(imap, smtp)| {
            crate::detect::DetectSetup::for_tests(
                options.test_hooks.tls.clone(),
                crate::detect::Ports {
                    imap,
                    smtp,
                    sieve: options
                        .test_hooks
                        .sieve_port
                        .unwrap_or(crate::detect::Ports::MAILCOW.sieve),
                    dav: options
                        .test_hooks
                        .dav_port
                        .unwrap_or(crate::detect::Ports::MAILCOW.dav),
                },
            )
            .with_resolver(detect_names.map(crate::net::Resolver::Table))
        });
        #[cfg(feature = "test-support")]
        let (connector, smtp, sieve) = match options.test_hooks.tls {
            Some(tls) => (
                connector.with_tls(crate::tls::TlsSource::Fixed(tls.clone())),
                smtp.with_tls(crate::tls::TlsSource::Fixed(tls.clone())),
                sieve.with_tls(crate::tls::TlsSource::Fixed(tls)),
            ),
            None => (connector, smtp, sieve),
        };
        #[cfg(not(feature = "test-support"))]
        let TestHooks {} = options.test_hooks;
        #[cfg(not(feature = "test-support"))]
        let pictures = crate::remote_images::Fetcher::default();
        // Calendars subscribed by address are fetched under the same deny
        // list as Load Images: one list of refusals for every fetch.
        #[cfg(not(feature = "test-support"))]
        let feeds = crate::calendar_feed::FeedFetcher::default();
        let feeds = feeds.with_deny(options.picture_deny.clone());
        let pictures = pictures.with_deny(options.picture_deny);
        #[allow(unused_mut)] // changed only with `test-support`
        let mut engine = Self::build(
            db,
            options.secrets,
            connector,
            smtp,
            Some(sieve),
            options.limits,
            options.html_worker,
            pictures,
        );
        engine.set_feeds(feeds);
        #[cfg(feature = "test-support")]
        if let Some(inner) = Arc::get_mut(&mut engine.inner) {
            let (tls, port) = dav_hooks;
            let mut dav = inner.dav.clone();
            if let Some(port) = port {
                dav = dav.with_port(port);
            }
            if let Some(tls) = tls {
                dav = dav.with_tls(crate::tls::TlsSource::Fixed(tls));
            }
            inner.dav = dav;
            if let Some(limit) = filters_time {
                inner.filters_time = limit;
            }
            if let Some(setup) = detect_setup {
                inner.detect = setup;
            }
            inner.test_mailcow_accounts = mailcow_accounts;
        }
        #[cfg(feature = "test-support")]
        if let Some((fetches, gap)) = feed_budget {
            engine.inner.feed_limits.set_budget(fetches, gap);
        }
        Ok(engine)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)] // the parts of an engine, each named; one field each
    fn build(
        db: Db,
        secrets: Arc<dyn SecretStore>,
        connector: Connector,
        smtp: SmtpConnector,
        sieve: Option<crate::managesieve::ManageSieveConnector>,
        limits: EngineLimits,
        html_worker: HtmlWorker,
        pictures: crate::remote_images::Fetcher,
    ) -> Self {
        let body_fetches = Arc::new(Semaphore::new(
            limits
                .max_body_fetches
                .clamp(1, EngineLimits::MAX_CONCURRENCY),
        ));
        let html_renders = Arc::new(Semaphore::new(
            limits
                .max_html_renders
                .clamp(1, EngineLimits::MAX_CONCURRENCY),
        ));
        let connections = Arc::new(ConnectionLimiter::new(
            limits
                .max_connections
                .clamp(1, EngineLimits::MAX_CONCURRENCY),
            limits
                .max_connections_per_owner
                .clamp(1, EngineLimits::MAX_CONCURRENCY),
            limits.connection_wait,
        ));
        let verify_slots = limits
            .max_verify_connections
            .clamp(1, EngineLimits::MAX_CONCURRENCY);
        let verify_connections = Arc::new(ConnectionLimiter::new(
            verify_slots,
            verify_slots,
            limits.connection_wait,
        ));
        let watch_slots = limits.max_watchers.clamp(1, EngineLimits::MAX_CONCURRENCY);
        let watch_connections = Arc::new(ConnectionLimiter::new(
            watch_slots,
            limits.max_watchers_per_owner.clamp(1, watch_slots),
            Duration::ZERO,
        ));
        let (limits_html_burst, limits_html_interval) =
            (limits.html_render_burst.max(1), limits.html_render_interval);
        let checks = Mutex::new(RateLimiter::new(
            limits.account_checks_per_owner.max(1),
            limits.account_check_interval,
        ));
        let detailed_connect_errors = !connector.policy().is_server();
        let sieve = sieve.unwrap_or_else(|| {
            crate::managesieve::ManageSieveConnector::with_dialer(connector.dialer().clone())
        });
        let dav = crate::dav::client::DavConnector::new(connector.dialer().clone());
        Self {
            inner: Arc::new(Inner {
                db,
                secrets,
                dav,
                dav_busy: Mutex::new(HashMap::new()),
                contacts_runs: Mutex::new(HashMap::new()),
                contacts_turns: Mutex::new(HashMap::new()),
                calendar_runs: Mutex::new(HashMap::new()),
                invitations_adding: Mutex::new(HashSet::new()),
                feeds: std::sync::RwLock::default(),
                feed_turns: Mutex::new(HashSet::new()),
                feed_limits: calendar_subscribe::FeedLimits::default(),
                lookup_limits: mail_settings::LookupLimits::default(),
                server_search_turns: Mutex::new(HashSet::new()),
                imports: Mutex::new(HashMap::new()),
                range_turns: Mutex::new(HashMap::new()),
                range_slots: Arc::new(Semaphore::new(crate::calendar::RANGES_ENGINE_WIDE)),
                search_slots: Arc::new(Semaphore::new(
                    crate::calendar::search::SEARCHES_ENGINE_WIDE,
                )),
                export_slots: Arc::new(Semaphore::new(
                    crate::calendar::export::EXPORTS_ENGINE_WIDE,
                )),
                connector,
                smtp,
                sieve,
                filter_saves: Mutex::new(HashSet::new()),
                filter_applies: Mutex::new(HashSet::new()),
                apply_slots: Arc::new(Semaphore::new(crate::filter_apply::SCANS_ENGINE_WIDE)),
                filters_time: FILTERS_TIME,
                detect: crate::detect::DetectSetup::default(),
                detect_slots: Arc::new(Semaphore::new(crate::detect::MAX_RUNNING_DETECTIONS)),
                test_mailcow_accounts: false,
                limits,
                detailed_connect_errors,
                gates: Mutex::new(HashMap::new()),
                body_fetches,
                html_renders,
                html_running: Arc::new(Mutex::new(HashMap::new())),
                html_starts: Arc::new(Mutex::new(RateLimiter::new(
                    limits_html_burst,
                    limits_html_interval,
                ))),
                html_cache: Arc::new(HtmlCache::default()),
                html_worker,
                connections,
                verify_connections,
                watch_connections,
                idle_offered: Mutex::new(HashMap::new()),
                checks,
                sends_in_flight: Mutex::new(HashSet::new()),
                drafts: drafts::DraftState::default(),
                changes: Mutex::new(HashMap::new()),
                pictures: Arc::new(pictures),
                kept_loads: crate::remote_images::KeptLoads::default(),
                keyword_rules: tags::KeywordRulesMemory::default(),
                load_claims: crate::remote_images::LoadClaims::default(),
                load_slots: Arc::new(Semaphore::new(crate::remote_images::LOADS_AT_ONCE)),
                picture_budget: crate::remote_images::OwnerBudget::default(),
                changes_base: random_changes_base(),
            }),
        }
    }

    /// The handle for `owner`'s accounts and mail. Cheap; make one per request.
    ///
    /// The engine trusts `owner`: the host must pass the id of the authenticated
    /// user (see [`OwnerId`]).
    pub fn for_owner(&self, owner: OwnerId) -> OwnerHandle {
        OwnerHandle {
            scope: self.scope(owner),
        }
    }

    /// Drops the pictures Load Images keeps for `owner` (and the documents
    /// made with them), at once: for example when the person signs out. A
    /// load of theirs running now keeps nothing.
    pub fn forget_loaded_images(&self, owner: &OwnerId) {
        self.inner.kept_loads.forget_owner(owner);
    }

    /// Puts `feeds` in place as the fetcher of subscribed calendars.
    pub(crate) fn set_feeds(&self, feeds: crate::calendar_feed::FeedFetcher) {
        if let Ok(mut slot) = self.inner.feeds.write() {
            *slot = Arc::new(feeds);
        }
    }

    pub(crate) fn scope(&self, owner: OwnerId) -> Scope {
        Scope {
            engine: self.clone(),
            owner,
            imap_only: None,
            hidden: None,
            before_added: None,
            more_accounts: 0,
        }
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

    /// The mail store's identifier: 32 lower-case hex digits (128 random bits
    /// from the operating system's random source), generated once when the
    /// store is first created (or, for a store from before it existed, when it
    /// is migrated) and never changed afterwards. Two databases never share one
    /// (short of copying the file); an in-memory store gets a fresh one each
    /// time it is opened. Not a secret: a host may use it to bind its own data
    /// to this database (the desktop app's saved passwords, for example, since
    /// account ids restart at 1 in every database).
    ///
    /// Opens the store if it is not open yet ([`Engine::new`] opens lazily).
    ///
    /// # Errors
    ///
    /// [`Error::Store`] if the store cannot be opened.
    pub fn store_id(&self) -> Result<String> {
        self.inner.db.store_id()
    }

    /// The engine's resource limits.
    pub fn limits(&self) -> &EngineLimits {
        &self.inner.limits
    }

    /// The engine's current connect policy.
    pub fn policy(&self) -> Arc<ConnectPolicy> {
        self.inner.connector.policy()
    }

    /// Replaces the connect policy for connections started from now on (IMAP and
    /// SMTP). Connections already open are not affected. A host calls this when
    /// the mail servers its administrator configured change, so the allow-list
    /// always matches the configuration.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the new policy is of the other kind (`server`
    /// versus `desktop`): an engine keeps the kind it was opened with, because the
    /// detail of its client errors depends on it.
    pub fn set_policy(&self, policy: ConnectPolicy) -> Result<()> {
        if policy.is_server() != self.inner.connector.policy().is_server() {
            return Err(Error::invalid_config(
                "policy",
                "cannot switch between the server and desktop policies",
            ));
        }
        self.inner.connector.dialer().set_policy(policy);
        Ok(())
    }

    /// Requires `hosts` to resolve to public addresses only
    /// ([`ConnectPolicy::require_public`]) for every connection (IMAP, SMTP,
    /// ManageSieve, DAV) while the returned hold lives. Holds are counted per
    /// host under the policy's lock, so two holders of one host never undo each
    /// other, and [`Engine::set_policy`] keeps them. IP addresses and empty
    /// names add nothing.
    #[must_use = "the requirement ends when the hold is dropped"]
    pub fn require_public(&self, hosts: Vec<String>) -> PublicOnlyHold {
        let dialer = self.inner.connector.dialer().clone();
        dialer.hold_public(&hosts);
        PublicOnlyHold { dialer, hosts }
    }

    /// Checks a mailbox password by logging in to `imap` and logging out again.
    /// Nothing is stored and no account is created. For hosts that let people sign
    /// in with their mailbox (the server's Mailbox Login): the host must pass the
    /// IMAP server **its administrator configured**, never one derived from the
    /// request.
    ///
    /// The connection is made under the [`ConnectPolicy`] and its own connection
    /// limit, [`EngineLimits::max_verify_connections`] (further checks wait up to
    /// [`EngineLimits::connection_wait`], then fail as busy). The returned error is
    /// client-safe; the code is logged, and the server's own words only at debug
    /// level, shortened.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::AuthenticationFailed`] for a wrong login or password,
    /// [`ErrorCode::InvalidInput`] for an unencrypted transport or an empty
    /// password, [`ErrorCode::ConnectionFailed`], [`ErrorCode::ServerRejected`]
    /// (also when the server cannot check passwords right now),
    /// [`ErrorCode::Timeout`], [`ErrorCode::Busy`].
    pub async fn verify_login(
        &self,
        imap: &crate::config::ServerEndpoint,
        login: &str,
        password: &Secret,
    ) -> Result<(), MailError> {
        self.verify_login_within(imap, login, password, None)
            .await
            .map_err(|failure| failure.error)
    }

    /// [`Engine::verify_login`], given up after `limit` (if any), saying how far
    /// the check got when it failed: a host that limits password guesses must
    /// count every attempt whose password reached the server and was not
    /// explicitly left unchecked — including one that timed out waiting for the
    /// answer, which the server may well have checked.
    ///
    /// # Errors
    ///
    /// A [`VerifyFailure`] with the client-safe error and its
    /// [`VerifyFailureKind`].
    pub async fn verify_login_within(
        &self,
        imap: &crate::config::ServerEndpoint,
        login: &str,
        password: &Secret,
        limit: Option<Duration>,
    ) -> Result<(), VerifyFailure> {
        let sent = std::sync::atomic::AtomicBool::new(false);
        let check = self.verify_login_inner(imap, login, password, &sent);
        let result = match limit {
            Some(limit) => tokio::time::timeout(limit, check)
                .await
                .unwrap_or(Err(Error::Timeout("checking the mailbox password"))),
            None => check.await,
        };
        let Err(err) = result else {
            return Ok(());
        };
        let sent = sent.load(std::sync::atomic::Ordering::SeqCst);
        let kind = VerifyFailure::of(&err, sent);
        let error = MailError::from_internal(&err, self.inner.detailed_connect_errors);
        tracing::info!(
            operation = "verify_login",
            code = error.code.as_str(),
            stage = kind.as_str(),
            "mailbox password check failed"
        );
        // The error text may quote the mail server, which an attacker can make say
        // anything: shortened, without control characters, and only at debug.
        tracing::debug!(
            operation = "verify_login",
            detail = %crate::error::server_text(&err.to_string()),
            "mailbox password check failure detail"
        );
        Err(VerifyFailure { error, kind })
    }

    /// Whether an IMAP server answers at `imap`: connects (TLS, or STARTTLS on a
    /// plain connection) under the connect policy and the verification
    /// connection limit, checks the certificate, reads the greeting and logs out.
    /// **No credentials are sent.** For "detect settings": the result says only
    /// that a mail server answers there, not that an account would work.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::ConnectionFailed`] (see [`MailError::connect_problem`]),
    /// [`ErrorCode::InvalidInput`] for an unencrypted transport,
    /// [`ErrorCode::Timeout`] after `limit`, [`ErrorCode::Busy`] when no
    /// verification connection is free.
    pub async fn probe_imap(
        &self,
        imap: &crate::config::ServerEndpoint,
        limit: Duration,
    ) -> Result<(), MailError> {
        let probe = async {
            self.inner.connector.check_transport(imap)?;
            let owner = OwnerId::new(VERIFY_OWNER)?;
            let permit = self.inner.verify_connections.acquire(&owner).await?;
            crate::detect::probe_imap(&self.inner.connector, imap, Some(permit)).await
        };
        let result = tokio::time::timeout(limit, probe)
            .await
            .unwrap_or(Err(Error::Timeout("looking for the mail server")));
        result.map_err(|err: Error| {
            let error = MailError::from_internal(&err, self.inner.detailed_connect_errors);
            tracing::info!(
                operation = "probe_imap",
                code = error.code.as_str(),
                "no IMAP server answered"
            );
            error
        })
    }

    /// Detect Settings for a Mailcow server at `host` (a host name or IP
    /// address the administrator typed): looks the name up **once**, vets
    /// every address, then asks IMAP (993, TLS), SMTP submission (587,
    /// STARTTLS), ManageSieve (4190, STARTTLS) and the `SOGo` DAV address
    /// (`https://host/SOGo/dav/`) on exactly those addresses, at the same time,
    /// within fixed time limits. **No credentials are sent anywhere.** See
    /// [`crate::detect`] for the address rules and what each answer means.
    ///
    /// The answer is a fixed outcome per service; nothing the servers said, no
    /// address and no error text is in it.
    ///
    /// At most [`crate::detect::MAX_RUNNING_DETECTIONS`] run at once in this
    /// engine, whoever calls; the caller still bounds how often (the server's
    /// setup route counts per setup session, client address and server-wide).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] when `host` is not a host name or IP
    /// address; [`ErrorCode::Busy`] while the maximum already runs.
    pub async fn detect_mailcow(
        &self,
        host: &str,
        private_network: bool,
    ) -> Result<crate::detect::Detection, MailError> {
        let Ok(_slot) = self.inner.detect_slots.clone().try_acquire_owned() else {
            return Err(MailError::from_internal(
                &Error::Busy("Detect Settings is already running; try again shortly".into()),
                false,
            ));
        };
        crate::detect::detect(&self.inner.detect, host, private_network)
            .await
            .map_err(|err| MailError::from_internal(&err, false))
    }

    /// Checks a sending password by signing in to the SMTP submission server
    /// `smtp` and saying `QUIT`: **nothing is sent** (no `MAIL FROM`, no
    /// recipient), nothing is stored and no account is created. Connects under
    /// the [`ConnectPolicy`] and the verification connection limit like
    /// [`Engine::verify_login_within`], over TLS or STARTTLS only (credentials
    /// never travel unencrypted), and is given up after `limit` (if any).
    ///
    /// Only an SMTP `535` counts as a rejected password; `454`, other `4xx` and
    /// `534` mean the server could not check it now
    /// ([`VerifyFailureKind::Unavailable`]).
    ///
    /// # Errors
    ///
    /// A [`VerifyFailure`] with the client-safe error and its
    /// [`VerifyFailureKind`], as for [`Engine::verify_login_within`].
    pub async fn verify_smtp_login_within(
        &self,
        smtp: &crate::config::ServerEndpoint,
        login: &str,
        password: &Secret,
        limit: Option<Duration>,
    ) -> Result<(), VerifyFailure> {
        let sent = std::sync::atomic::AtomicBool::new(false);
        let check = async {
            self.inner.smtp.check_transport(smtp)?;
            if password.is_empty() || login.is_empty() {
                return Err(Error::invalid_config("smtp_password", "must not be empty"));
            }
            let owner = OwnerId::new(VERIFY_OWNER)?;
            let permit = self.inner.verify_connections.acquire(&owner).await?;
            smtp_sign_in(&self.inner.smtp, smtp, login, password, permit, &sent).await
        };
        let result = match limit {
            Some(limit) => tokio::time::timeout(limit, check)
                .await
                .unwrap_or(Err(Error::Timeout("checking the sending password"))),
            None => check.await,
        };
        let Err(err) = result else {
            return Ok(());
        };
        let kind = VerifyFailure::of(&err, sent.load(std::sync::atomic::Ordering::SeqCst));
        let error = MailError::from_internal(&err, self.inner.detailed_connect_errors);
        tracing::info!(
            operation = "verify_smtp_login",
            code = error.code.as_str(),
            stage = kind.as_str(),
            "sending password check failed"
        );
        tracing::debug!(
            operation = "verify_smtp_login",
            detail = %crate::error::server_text(&err.to_string()),
            "sending password check failure detail"
        );
        Err(VerifyFailure { error, kind })
    }

    async fn verify_login_inner(
        &self,
        imap: &crate::config::ServerEndpoint,
        login: &str,
        password: &Secret,
        sent: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        self.inner.connector.check_transport(imap)?;
        if password.is_empty() || login.is_empty() {
            return Err(Error::invalid_config("password", "must not be empty"));
        }
        let owner = OwnerId::new(VERIFY_OWNER)?;
        let permit = self.inner.verify_connections.acquire(&owner).await?;
        let mut session = self
            .inner
            .connector
            .connect(imap)
            .await
            .map_err(Error::connect("IMAP"))?;
        session.hold(permit);
        // From here the password may reach the server.
        sent.store(true, std::sync::atomic::Ordering::SeqCst);
        session.login(login, password).await?;
        session.logout().await;
        Ok(())
    }

    fn db(&self) -> &Db {
        &self.inner.db
    }

    fn gate(&self, id: AccountId) -> Result<GateRef> {
        let mut gates = self
            .inner
            .gates
            .lock()
            .map_err(|_| Error::Internal("account gate map poisoned".into()))?;
        let per_account = self
            .inner
            .limits
            .max_body_fetches_per_account
            .clamp(1, EngineLimits::MAX_CONCURRENCY);
        let gate = gates
            .entry(id)
            .or_insert_with(|| {
                Arc::new(Gate {
                    life: Arc::new(RwLock::new(())),
                    sync: Arc::new(tokio::sync::Mutex::new(())),
                    bodies: Arc::new(Semaphore::new(per_account)),
                    removing: watch::Sender::new(false),
                    lock_waiters: watch::Sender::new(0),
                    settings: watch::Sender::new(0),
                    activity: Arc::default(),
                })
            })
            .clone();
        Ok(GateRef {
            inner: self.inner.clone(),
            id,
            gate,
        })
    }

    /// Bounds a sync (or Sent-folder save) by [`EngineLimits::sync_timeout`], so the
    /// account's sync lock cannot be held indefinitely.
    async fn time_limited<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::time::timeout(self.inner.limits.sync_timeout, work)
            .await
            .map_err(|_| Error::Timeout("synchronising the account (time limit reached)"))?
    }
}

/// Signs in to the SMTP submission server `smtp` with `password` and says
/// `QUIT`: nothing is sent. `sent` is set once the password may reach the
/// server. The connection holds `permit` until it ends.
async fn smtp_sign_in(
    connector: &SmtpConnector,
    smtp: &crate::config::ServerEndpoint,
    login: &str,
    password: &Secret,
    permit: crate::net::ConnectionPermit,
    sent: &std::sync::atomic::AtomicBool,
) -> Result<()> {
    let mut session = connector
        .connect(smtp)
        .await
        .map_err(Error::connect("SMTP"))?;
    session.hold(permit);
    // From here the password may reach the server.
    sent.store(true, std::sync::atomic::Ordering::SeqCst);
    session.authenticate(login, password).await?;
    session.quit().await;
    Ok(())
}

/// Test-only constructors and accessors.
#[cfg(test)]
impl Engine {
    /// An ephemeral engine with a custom IMAP connector, for the local owner.
    pub(crate) fn with_connector(connector: Connector) -> Scope {
        Self::with_connectors(
            connector,
            SmtpConnector::for_tests(crate::tls::TlsSource::Platform, false),
        )
    }

    /// An ephemeral engine with custom IMAP and SMTP connectors, for the local
    /// owner.
    pub(crate) fn with_connectors(connector: Connector, smtp: SmtpConnector) -> Scope {
        Self::with_limits(connector, smtp, EngineLimits::default())
    }

    /// An ephemeral engine with custom connectors and limits, for the local owner.
    pub(crate) fn with_limits(
        connector: Connector,
        smtp: SmtpConnector,
        limits: EngineLimits,
    ) -> Scope {
        Self::with_secrets(connector, smtp, limits, Arc::new(MemorySecretStore::new()))
    }

    /// [`Self::with_limits`] with its passwords kept in `secrets`.
    pub(crate) fn with_secrets(
        connector: Connector,
        smtp: SmtpConnector,
        limits: EngineLimits,
        secrets: Arc<dyn SecretStore>,
    ) -> Scope {
        assert!(limits.validate().is_ok(), "invalid test limits");
        Self::build(
            Db::new(StoreLocation::InMemory),
            secrets,
            connector,
            smtp,
            None,
            limits,
            HtmlWorker::InProcess,
            crate::remote_images::Fetcher::default(),
        )
        .scope(OwnerId::local())
    }

    /// An ephemeral engine with a custom IMAP connector and filter service
    /// connector, and `filters_time` as the time limit of a filters read or
    /// save (normally [`FILTERS_TIME`]), for the local owner.
    pub(crate) fn with_sieve_time(
        connector: Connector,
        sieve: crate::managesieve::ManageSieveConnector,
        filters_time: Duration,
    ) -> Scope {
        let mut engine = Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            connector,
            SmtpConnector::for_tests(crate::tls::TlsSource::Platform, true),
            Some(sieve),
            EngineLimits::default(),
            HtmlWorker::InProcess,
            crate::remote_images::Fetcher::default(),
        );
        if let Some(inner) = Arc::get_mut(&mut engine.inner) {
            inner.filters_time = filters_time;
        }
        engine.scope(OwnerId::local())
    }

    /// An ephemeral engine with custom connectors and picture fetcher (Load
    /// Images tests), for the local owner.
    pub(crate) fn with_fetcher(
        connector: Connector,
        smtp: SmtpConnector,
        pictures: crate::remote_images::Fetcher,
    ) -> Scope {
        Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            connector,
            smtp,
            None,
            EngineLimits::default(),
            HtmlWorker::InProcess,
            pictures,
        )
        .scope(OwnerId::local())
    }

    /// An ephemeral engine with a custom IMAP connector and DAV connector,
    /// for the local owner.
    pub(crate) fn with_dav(connector: Connector, dav: crate::dav::client::DavConnector) -> Scope {
        Self::with_dav_parts(
            connector,
            SmtpConnector::for_tests(crate::tls::TlsSource::Platform, true),
            dav,
            EngineLimits::default(),
        )
    }

    /// [`Engine::with_dav`] with an SMTP connector and limits of its own.
    pub(crate) fn with_dav_parts(
        connector: Connector,
        smtp: SmtpConnector,
        dav: crate::dav::client::DavConnector,
        limits: EngineLimits,
    ) -> Scope {
        assert!(limits.validate().is_ok(), "invalid test limits");
        let mut engine = Self::build(
            Db::new(StoreLocation::InMemory),
            Arc::new(MemorySecretStore::new()),
            connector,
            smtp,
            None,
            limits,
            HtmlWorker::InProcess,
            crate::remote_images::Fetcher::default(),
        );
        if let Some(inner) = Arc::get_mut(&mut engine.inner) {
            inner.dav = dav;
        }
        engine.scope(OwnerId::local())
    }

    pub(crate) fn db_for_tests(&self) -> &Db {
        &self.inner.db
    }

    pub(crate) fn secrets_for_tests(&self) -> &Arc<dyn SecretStore> {
        &self.inner.secrets
    }

    /// Number of accounts with a gate (tests check that gates are cleaned up).
    pub(crate) fn gate_count_for_tests(&self) -> usize {
        self.inner.gates.lock().map_or(usize::MAX, |g| g.len())
    }

    /// Owners tracked by the connection limiter and the rate limiter.
    pub(crate) fn tracked_owners_for_tests(&self) -> (usize, usize) {
        (
            self.inner.connections.tracked_owners(),
            self.inner.checks.lock().map_or(usize::MAX, |c| c.tracked()),
        )
    }
}

// ------------------------------------------------------------------- the scope

/// An engine restricted to one owner: the implementation behind
/// [`OwnerHandle`], returning the detailed internal [`Error`].
#[derive(Debug, Clone)]
pub(crate) struct Scope {
    engine: Engine,
    owner: OwnerId,
    /// When set, only the owner's accounts whose IMAP endpoint has this
    /// [`ServerEndpoint::fingerprint`](crate::config::ServerEndpoint::fingerprint)
    /// exist for this scope (see [`OwnerHandle::restricted_to_imap`]).
    imap_only: Option<Arc<str>>,
    /// When set, these accounts of the owner do not exist for this scope (see
    /// [`OwnerHandle::without_accounts`]).
    hidden: Option<Arc<[AccountId]>>,
    /// Called with the id of an account [`Scope::add_account`] is about to
    /// store (see [`OwnerHandle::before_account_added`]).
    before_added: Option<BeforeAdded>,
    /// How many accounts more than `max_accounts_per_owner`
    /// [`Scope::add_account`] allows (see
    /// [`OwnerHandle::with_more_accounts`]).
    more_accounts: u32,
}

/// The hook of [`OwnerHandle::before_account_added`].
#[derive(Clone)]
struct BeforeAdded(Arc<dyn Fn(AccountId) -> Result<()> + Send + Sync>);

impl std::fmt::Debug for BeforeAdded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BeforeAdded")
    }
}

/// Tests reach the engine's test accessors through a scope.
#[cfg(test)]
impl std::ops::Deref for Scope {
    type Target = Engine;

    fn deref(&self) -> &Engine {
        &self.engine
    }
}

impl Scope {
    fn inner(&self) -> &Inner {
        &self.engine.inner
    }

    /// The fetcher of subscribed calendars.
    fn feeds(&self) -> Arc<crate::calendar_feed::FeedFetcher> {
        self.inner()
            .feeds
            .read()
            .map_or_else(|p| Arc::clone(&p.into_inner()), |f| Arc::clone(&f))
    }

    /// Load Images loads kept, of every owner (tests).
    #[cfg(test)]
    pub(crate) fn kept_loads_for_tests(&self) -> usize {
        self.inner().kept_loads.len()
    }

    fn db(&self) -> &Db {
        self.engine.db()
    }

    pub(crate) fn owner(&self) -> &OwnerId {
        &self.owner
    }

    /// Whether this scope may see `account` (see `imap_only` and `hidden`).
    fn sees(&self, account: &Account) -> bool {
        visible(self.imap_only.as_deref(), self.hidden.as_deref(), account)
    }

    /// Whether this scope sees only some of the owner's accounts.
    fn restricted(&self) -> bool {
        self.imap_only.is_some() || self.hidden.is_some()
    }

    /// The client-safe form of `err` under this engine's policy.
    pub(crate) fn client_error(&self, err: &Error) -> MailError {
        MailError::from_internal(err, self.inner().detailed_connect_errors)
    }

    fn key(&self, account: AccountId, kind: SecretKind) -> SecretKey {
        SecretKey::new(self.owner.clone(), account, kind)
    }

    async fn secret_get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>> {
        let store = self.inner().secrets.clone();
        let key = self.key(account, kind);
        blocking(move || store.get(&key)).await
    }

    async fn secret_set(&self, account: AccountId, kind: SecretKind, secret: Secret) -> Result<()> {
        let store = self.inner().secrets.clone();
        let key = self.key(account, kind);
        blocking(move || store.set(&key, secret)).await
    }

    async fn secret_delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        let store = self.inner().secrets.clone();
        let key = self.key(account, kind);
        blocking(move || store.delete(&key)).await
    }

    async fn secrets_delete_account(&self, account: AccountId) -> Result<()> {
        let store = self.inner().secrets.clone();
        let owner = self.owner.clone();
        blocking(move || store.delete_account(&owner, account)).await
    }

    /// The account `id` of this owner. The single lookup that decides "not found"
    /// for another owner's account and a missing one alike.
    async fn account(&self, id: AccountId) -> Result<Account> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.account(&owner, id))
            .await?
            .filter(|a| self.sees(a))
            .ok_or_else(|| account_not_found(id))
    }

    /// Enters the account's gate and reads the account under it.
    async fn access(&self, id: AccountId, kind: Access) -> Result<AccountAccess> {
        // Another owner's account is refused here, before its gate or locks are
        // touched: it behaves exactly like an id that does not exist.
        self.account(id).await?;
        let gate = self.engine.gate(id)?;
        let removing = gate.gate.removing.subscribe();
        let yielding = (kind == Access::Background).then(|| gate.gate.lock_waiters.subscribe());
        // Counted while it waits for the lock (also when the wait is cancelled):
        // a background sync holding the lock gives way meanwhile.
        let _waiting = matches!(kind, Access::SyncWait | Access::SyncWaitFor(_))
            .then(|| LockWaiter::new(gate.gate.clone()));
        let life = gate.gate.life.clone();
        let sync = gate.gate.sync.clone();
        let acquire = async move {
            let life = life.read_owned().await;
            let sync = match kind {
                Access::Sync | Access::Background => Some(sync.try_lock_owned().map_err(|_| {
                    Error::Busy("a sync of this account is already running".into())
                })?),
                Access::SyncWait => Some(sync.lock_owned().await),
                Access::SyncWaitFor(wait) => Some(
                    tokio::time::timeout(wait, sync.lock_owned())
                        .await
                        .map_err(|_| {
                            Error::Busy(
                                "the account is being synchronised; try again in a moment".into(),
                            )
                        })?,
                ),
                Access::Shared | Access::Uninterruptible => None,
            };
            Ok((life, sync))
        };
        let (life, sync) = match kind {
            Access::Uninterruptible => acquire.await?,
            Access::Shared
            | Access::Sync
            | Access::Background
            | Access::SyncWait
            | Access::SyncWaitFor(_) => cancel_on_removal(removing.clone(), id, acquire).await?,
        };
        // Under the lock: the account may have been removed while this waited.
        let account = self.account(id).await?;
        Ok(AccountAccess {
            account,
            removing,
            yielding,
            _sync: sync,
            _life: life,
            gate,
        })
    }

    /// Connects to the account's IMAP server under the connection limits and logs
    /// in with its stored password. Only called with an account read under its
    /// gate.
    async fn login(&self, account: &Account) -> Result<Session> {
        let password = self
            .secret_get(account.id, SecretKind::ImapPassword)
            .await?
            .ok_or(Error::MissingSecret(account.id.0))?;
        let mut session = self.connect_imap(account).await?;
        session
            .login(account.config.login_name(), &password)
            .await?;
        Ok(session)
    }

    async fn connect_imap(&self, account: &Account) -> Result<Session> {
        let permit = self.inner().connections.acquire(&self.owner).await?;
        let mut session = self
            .inner()
            .connector
            .connect(&account.config.imap)
            .await
            .map_err(Error::connect("IMAP"))?;
        session.hold(permit);
        if let Some(activity) = self.activity_of(account.id) {
            session.mark_changes_in(activity);
        }
        Ok(session)
    }

    /// Where the account's own changes are marked ([`Gate::activity`]),
    /// when its gate exists (it does under [`Self::access`]).
    fn activity_of(&self, id: AccountId) -> Option<Arc<crate::watch::Activity>> {
        self.inner()
            .gates
            .lock()
            .ok()?
            .get(&id)
            .map(|gate| gate.activity.clone())
    }

    /// Opens a signed-in session with the filter service of `account`'s mail
    /// host, holding one of the owner's connection permits. A missing service
    /// and a refused sign-in are states, not errors ([`crate::filters`]).
    async fn open_sieve(&self, account: &Account) -> Result<SieveOpen> {
        let password = self
            .secret_get(account.id, SecretKind::ImapPassword)
            .await?
            .ok_or(Error::MissingSecret(account.id.0))?;
        let permit = self.inner().connections.acquire(&self.owner).await?;
        let mut session = match self
            .inner()
            .sieve
            .connect_for_account(&account.config)
            .await
        {
            Ok(session) => session,
            Err(e) if crate::filters::is_unavailable(&e) => {
                tracing::debug!(error = %Error::sieve(e), "no usable filter service");
                return Ok(SieveOpen::Unavailable);
            }
            Err(e) => return Err(Error::sieve(e)),
        };
        match session
            .authenticate_plain(account.config.login_name(), &password)
            .await
        {
            Ok(()) => Ok(SieveOpen::Ready(Box::new(session), permit)),
            // A user name or password with a NUL cannot be sent in a PLAIN
            // sign-in (nothing was sent): to the filter service it is a
            // sign-in that cannot work, not a request to load again.
            Err(
                Error::AuthenticationFailed(_)
                | Error::CredentialsRefused(_)
                | Error::InvalidConfig { .. },
            ) => Ok(SieveOpen::SignInRefused),
            Err(e) => Err(Error::sieve(e)),
        }
    }

    /// [`OwnerHandle::filters`].
    pub(crate) async fn filters(&self, id: AccountId) -> Result<crate::filters::Filters> {
        use crate::filters::{Filters, FiltersState};
        let access = self.access(id, Access::Shared).await?;
        let account = &access.account;
        let (server, custom_server) = account.config.filter_server();
        let work = async {
            Ok::<_, Error>(match self.open_sieve(account).await? {
                SieveOpen::Unavailable => FiltersState::Unavailable,
                SieveOpen::SignInRefused => FiltersState::SignInRefused,
                SieveOpen::Ready(mut session, _permit) => {
                    let set = crate::filters::read(&mut session)
                        .await
                        .map_err(Error::sieve)?;
                    session.logout().await;
                    FiltersState::Ready(set)
                }
            })
        };
        let state = tokio::time::timeout(self.inner().filters_time, work)
            .await
            .map_err(|_| Error::sieve(Error::Timeout("reading the filters")))??;
        Ok(Filters {
            host: server.host,
            port: server.port,
            custom_server,
            state,
        })
    }

    /// [`OwnerHandle::save_filters`].
    pub(crate) async fn save_filters(
        &self,
        id: AccountId,
        request: crate::filters::FiltersSave,
    ) -> Result<crate::filters::SaveOutcome> {
        use crate::filters::SaveOutcome;
        let access = self.access(id, Access::Shared).await?;
        if request.version.is_empty()
            || request.version.chars().count() > crate::filters::MAX_VERSION_CHARS
        {
            return Err(Error::invalid_config(
                "filters.version",
                "not a version WeMailIt gave",
            ));
        }
        if request.rules.len() > crate::sieve::MAX_RULES {
            return Err(Error::TooMany(format!(
                "More than {} filter rules",
                crate::sieve::MAX_RULES
            )));
        }
        if let Some(invalid) = crate::filters::check(&request)? {
            return Ok(invalid);
        }
        let _claim = FilterSaveClaim::take(&self.engine.inner, id)?;
        let account = &access.account;
        let work = async {
            Ok::<_, Error>(match self.open_sieve(account).await? {
                SieveOpen::Unavailable => SaveOutcome::Unavailable,
                SieveOpen::SignInRefused => SaveOutcome::SignInRefused,
                SieveOpen::Ready(mut session, _permit) => {
                    let outcome = crate::filters::save(&mut session, &request)
                        .await
                        .map_err(Error::sieve)?;
                    session.logout().await;
                    outcome
                }
            })
        };
        tokio::time::timeout(self.inner().filters_time, work)
            .await
            .map_err(|_| Error::sieve(Error::Timeout("saving the filters")))?
    }

    /// [`OwnerHandle::vacation`].
    pub(crate) async fn vacation(&self, id: AccountId) -> Result<crate::vacation::VacationInfo> {
        use crate::vacation::{VacationInfo, VacationState};
        let access = self.access(id, Access::Shared).await?;
        let account = &access.account;
        let (server, custom_server) = account.config.filter_server();
        let work = async {
            Ok::<_, Error>(match self.open_sieve(account).await? {
                SieveOpen::Unavailable => VacationState::Unavailable,
                SieveOpen::SignInRefused => VacationState::SignInRefused,
                SieveOpen::Ready(mut session, _permit) => {
                    let set = crate::vacation::read(&mut session)
                        .await
                        .map_err(Error::sieve)?;
                    session.logout().await;
                    VacationState::Ready(Box::new(set))
                }
            })
        };
        let state = tokio::time::timeout(self.inner().filters_time, work)
            .await
            .map_err(|_| Error::sieve(Error::Timeout("reading the vacation reply")))??;
        Ok(VacationInfo {
            host: server.host,
            port: server.port,
            custom_server,
            main_address: account.config.email.clone(),
            addresses: vec![account.config.email.clone()],
            state,
        })
    }

    /// [`OwnerHandle::save_vacation`].
    pub(crate) async fn save_vacation(
        &self,
        id: AccountId,
        request: crate::vacation::VacationSave,
    ) -> Result<crate::vacation::VacationSaveOutcome> {
        use crate::vacation::VacationSaveOutcome;
        let access = self.access(id, Access::Shared).await?;
        if request.version.is_empty()
            || request.version.chars().count() > crate::filters::MAX_VERSION_CHARS
        {
            return Err(Error::invalid_config(
                "vacation.version",
                "not a version WeMailIt gave",
            ));
        }
        let account = &access.account;
        let main = account.config.email.clone();
        let known = vec![main.clone()];
        // Every field before connecting (a request without a zone keeps the
        // stored one: decided once the script is read).
        if let Err(issues) = crate::sieve::precheck_vacation(
            &request.vacation,
            request.time_zone.as_deref(),
            &main,
            &known,
        ) {
            return Ok(VacationSaveOutcome::Invalid(issues));
        }
        let _claim = FilterSaveClaim::take(&self.engine.inner, id)?;
        let work = async {
            Ok::<_, Error>(match self.open_sieve(account).await? {
                SieveOpen::Unavailable => VacationSaveOutcome::Unavailable,
                SieveOpen::SignInRefused => VacationSaveOutcome::SignInRefused,
                SieveOpen::Ready(mut session, _permit) => {
                    let outcome = crate::vacation::save(&mut session, &request, &main, &known)
                        .await
                        .map_err(Error::sieve)?;
                    session.logout().await;
                    outcome
                }
            })
        };
        tokio::time::timeout(self.inner().filters_time, work)
            .await
            .map_err(|_| Error::sieve(Error::Timeout("saving the vacation reply")))?
    }

    /// [`OwnerHandle::apply_filter_rule`].
    #[allow(clippy::too_many_lines)] // the steps of one application, in order
    pub(crate) async fn apply_filter_rule(
        &self,
        account: AccountId,
        rule: crate::sieve::Rule,
        mode: crate::filter_apply::ApplyMode,
    ) -> Result<crate::filter_apply::RuleApplication> {
        use crate::filter_apply::{
            plan, scan, unchecked_header, ApplyMode, ApplyOutcome, Matcher, MoveWhere,
            RuleApplication, Scan, SCAN_LIMIT,
        };
        use crate::model::ActionOutcome;
        // Ownership first: another owner's account is not found.
        let folders = self.list_folders(account).await?;
        crate::sieve::validate_rules(std::slice::from_ref(&rule))
            .map_err(|_| Error::invalid_config("filters.rule", "not a rule WeMailIt can save"))?;
        let inbox = folders
            .iter()
            .find(|f| f.role == Some(FolderRole::Inbox))
            .ok_or_else(|| Error::invalid_config("folder", "the account has no Inbox yet"))?;
        let max = self.inner().limits.max_action_messages;
        let cap = u32::try_from(max).unwrap_or(u32::MAX);
        let plan = plan(&rule);
        let mut result = RuleApplication {
            folder: inbox.id,
            folder_name: inbox.name.clone(),
            outcome: ApplyOutcome::Counted,
            total: 0,
            scanned: 0,
            matched: 0,
            changed: 0,
            failed: 0,
            remaining: 0,
            partly_changed: 0,
            cap,
            not_applied: plan.not_applied.clone(),
        };
        if let Some(header) = unchecked_header(&rule) {
            result.outcome = ApplyOutcome::CannotCheck {
                header: header.to_owned(),
            };
            return Ok(result);
        }
        if plan.is_empty() {
            result.outcome = ApplyOutcome::NothingToApply;
            return Ok(result);
        }
        // The target is resolved before anything is looked at or changed: a
        // folder the account lacks, Trash included, is Folder Missing.
        // Folder names in rules are decoded names (`Folder::name`).
        let found = match &plan.target {
            None => Ok(None),
            Some(MoveWhere::Trash) => folders
                .iter()
                .find(|f| f.role == Some(FolderRole::Trash) && f.selectable)
                .map(Some)
                .ok_or_else(|| {
                    rule.actions
                        .iter()
                        .rev()
                        .find_map(|a| match a {
                            crate::sieve::Action::MoveToTrash { folder } => Some(folder.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| "Trash".to_owned())
                }),
            Some(MoveWhere::Folder(name)) => folders
                .iter()
                .find(|f| f.name == *name && f.selectable)
                .map(Some)
                .ok_or_else(|| name.clone()),
        };
        let target = match found {
            // Moving Inbox's mail to Inbox: nothing to move.
            Ok(Some(f)) if f.id == inbox.id => None,
            Ok(f) => f.map(|f| f.id),
            Err(folder) => {
                result.outcome = ApplyOutcome::FolderMissing { folder };
                return Ok(result);
            }
        };
        // One run per owner and a few in the engine, counting too.
        let _claim = FilterApplyClaim::take(&self.engine.inner, &self.owner)?;
        let deadline = std::time::Instant::now() + self.inner().limits.apply_scan_time;
        let owner = self.owner.clone();
        let folder = inbox.id;
        let (total, candidates) = self
            .db()
            .read(move |s| s.apply_candidates(&owner, folder, SCAN_LIMIT))
            .await?;
        // The check itself is CPU work: off the async workers, under the
        // deadline.
        let matcher = Matcher::new(&rule);
        let (candidates, found) = blocking(move || {
            let found = scan(&matcher, &candidates, deadline);
            Ok((candidates, found))
        })
        .await?;
        let matching: Vec<&crate::filter_apply::Candidate> = match found {
            Scan::Done(indexes) => indexes.into_iter().map(|i| &candidates[i]).collect(),
            Scan::TimedOut(checked) => {
                tracing::warn!(
                    owner = %self.owner,
                    account = %account,
                    checked,
                    "checking mail already here took too long; nothing changed"
                );
                return Err(Error::Busy(
                    "Checking the mail already here took too long; nothing was changed".into(),
                ));
            }
        };
        result.total = total;
        result.scanned = u32::try_from(candidates.len()).unwrap_or(u32::MAX);
        result.matched = u32::try_from(matching.len()).unwrap_or(u32::MAX);
        if mode == ApplyMode::Count {
            return Ok(result);
        }
        // Only messages the flags would change, when nothing is moved.
        let mut chosen: Vec<MessageId> = matching
            .iter()
            .filter(|m| {
                target.is_some()
                    || (plan.flags.seen == Some(true) && !m.seen)
                    || (plan.flags.flagged == Some(true) && !m.flagged)
            })
            .map(|m| m.id)
            .collect();
        drop(matching);
        drop(candidates);
        let over = chosen.len().saturating_sub(max);
        chosen.truncate(max);
        result.remaining = u32::try_from(over).unwrap_or(u32::MAX);
        result.outcome = ApplyOutcome::Applied;
        if chosen.is_empty() {
            return Ok(result);
        }
        let flags_wanted = plan.flags.seen.is_some() || plan.flags.flagged.is_some();
        // The move first: it fails only when nothing changed on the server, so
        // an error here is a plain error with nothing changed. Then the flags,
        // on the moved copies (or in Inbox when nothing moves); a failure there
        // is reported in the counts (`partly_changed`), never as an error
        // after something changed.
        let mut moved: HashMap<MessageId, (ActionOutcome, Option<MessageId>)> = HashMap::new();
        if let Some(to) = target {
            let selection = ActionSelection {
                folder,
                messages: chosen.clone(),
                conversations: Vec::new(),
            };
            let report = Box::pin(self.move_messages(selection, MoveTarget::Folder(to))).await?;
            for r in report.results {
                moved.insert(r.message, (r.outcome, r.moved_to));
            }
        }
        // The messages the flags go on, as (the chosen message, where it is now).
        let flag_on: Vec<(MessageId, MessageId)> = match target {
            None => chosen.iter().map(|id| (*id, *id)).collect(),
            Some(_) => chosen
                .iter()
                .filter_map(|id| match moved.get(id) {
                    Some((ActionOutcome::Done, Some(copy))) => Some((*id, *copy)),
                    _ => None,
                })
                .collect(),
        };
        let mut marked: HashSet<MessageId> = HashSet::new();
        let mut gone: HashSet<MessageId> = HashSet::new();
        if flags_wanted && !flag_on.is_empty() {
            let selection = ActionSelection {
                folder: target.unwrap_or(folder),
                messages: flag_on.iter().map(|(_, now)| *now).collect(),
                conversations: Vec::new(),
            };
            match Box::pin(self.set_flags(selection, plan.flags)).await {
                Ok(report) => {
                    for r in report.results {
                        match r.outcome {
                            ActionOutcome::Done => {
                                marked.insert(r.message);
                            }
                            ActionOutcome::Gone => {
                                gone.insert(r.message);
                            }
                            _ => {}
                        }
                    }
                }
                Err(err) => {
                    // Refused or cut off part-way: what the store now says
                    // (the flags the server reported are kept there).
                    tracing::warn!(
                        owner = %self.owner,
                        account = %account,
                        code = self.client_error(&err).code.as_str(),
                        "setting flags while applying a filter rule failed"
                    );
                    let owner = self.owner.clone();
                    let ids: Vec<MessageId> = flag_on.iter().map(|(_, now)| *now).collect();
                    let wanted = plan.flags;
                    marked = self
                        .db()
                        .read(move |s| {
                            let mut done = HashSet::new();
                            for id in ids {
                                if let Some(m) = s.message(&owner, id)? {
                                    let seen = wanted.seen.is_none_or(|v| m.flags.seen == v);
                                    let flagged =
                                        wanted.flagged.is_none_or(|v| m.flags.flagged == v);
                                    if seen && flagged {
                                        done.insert(id);
                                    }
                                }
                            }
                            Ok(done)
                        })
                        .await?;
                }
            }
        }
        for id in &chosen {
            let now = match target {
                None => Some(*id),
                Some(_) => match moved.get(id) {
                    // Moved or deleted elsewhere meanwhile: nothing to do.
                    Some((ActionOutcome::Gone, _)) => continue,
                    Some((ActionOutcome::Done, copy)) => *copy,
                    _ => {
                        result.failed += 1;
                        continue;
                    }
                },
            };
            if !flags_wanted {
                result.changed += 1;
                continue;
            }
            match now {
                Some(now) if marked.contains(&now) => result.changed += 1,
                Some(now) if gone.contains(&now) && target.is_none() => {}
                _ if target.is_some() => {
                    // Moved, but its flags are not (known to be) set.
                    result.partly_changed += 1;
                    result.failed += 1;
                }
                _ => result.failed += 1,
            }
        }
        tracing::info!(
            owner = %self.owner,
            account = %account,
            matched = result.matched,
            changed = result.changed,
            failed = result.failed,
            partly = result.partly_changed,
            "filter rule applied to mail already here"
        );
        Ok(result)
    }

    /// [`OwnerHandle::set_filter_server`].
    pub(crate) async fn set_filter_server(
        &self,
        account: AccountId,
        server: Option<crate::config::FilterServer>,
    ) -> Result<Account> {
        let access = self.access(account, Access::Shared).await?;
        let mut config = access.account.config.clone();
        config.filters = server
            .map(|s| crate::config::FilterServer::new(s.host.trim(), s.port))
            .filter(|s| !s.is_default_for(&config.imap.host));
        config.validate()?;
        // Checked now, before anything is stored: the port rule of the
        // connect policy, as for a mail server the person enters. The
        // addresses are vetted on every connection.
        self.inner()
            .sieve
            .check_account(&config)
            .map_err(|err| match err {
                Error::PolicyDenied(_) => Error::invalid_config(
                    "filters.port",
                    "the connection rules here do not allow this mail server port",
                ),
                other => other,
            })?;
        let owner = self.owner.clone();
        let checked_host = config.imap.host.clone();
        let filters = config.filters.clone();
        // Only the filter server changes, on the account as stored now (read
        // under the store's writer in the same call): a server change saved
        // meanwhile is not undone. If the IMAP host changed meanwhile, the
        // setting was checked against the old one: refused, nothing stored.
        let saved = access
            .interruptible(self.db().call(move |s| {
                let Some(current) = s.account(&owner, account)? else {
                    return Ok(None);
                };
                if !same_host(&current.config.imap.host, &checked_host) {
                    return Err(Error::Busy(
                        "The account's mail server was changed meanwhile; try again".into(),
                    ));
                }
                let mut stored = current.config;
                stored.filters = filters;
                Ok(s.update_account_servers(&owner, account, &stored, None)?
                    .then_some(stored))
            }))
            .await?;
        drop(access);
        let Some(config) = saved else {
            return Err(account_not_found(account));
        };
        tracing::info!(
            owner = %self.owner,
            account = %account,
            custom = config.filters.is_some(),
            "filter server setting changed"
        );
        Ok(Account {
            id: account,
            config,
        })
    }

    /// Takes one credential check of this owner, or fails as busy.
    fn take_check(&self) -> Result<()> {
        let allowed = self
            .inner()
            .checks
            .lock()
            .map_err(|_| Error::Internal("rate limiter poisoned".into()))?
            .try_take(&self.owner, Instant::now());
        if allowed {
            Ok(())
        } else {
            Err(Error::Busy(
                "too many account checks; wait a minute and try again".into(),
            ))
        }
    }

    // ---------------------------------------------------------------- accounts

    /// Logs in to the IMAP server of a new account and returns its folder list.
    async fn check_login(
        &self,
        config: &AccountConfig,
        password: &Secret,
    ) -> Result<Vec<RemoteFolder>> {
        let probe = Account {
            id: AccountId(0),
            config: config.clone(),
        };
        let mut session = self.connect_imap(&probe).await?;
        session.login(config.login_name(), password).await?;
        let folders = session.list().await?;
        session.logout().await;
        check_folder_list(&folders)?;
        Ok(folders)
    }

    pub(crate) async fn add_account(
        &self,
        mut config: AccountConfig,
        password: Secret,
    ) -> Result<Account> {
        config.validate()?;
        if self.inner().test_mailcow_accounts {
            config.made_for_mailcow = true;
        }
        if self
            .imap_only
            .as_deref()
            .is_some_and(|only| config.imap.fingerprint() != only)
        {
            return Err(Error::invalid_config(
                "imap",
                "must be the mail server this sign-in was checked against",
            ));
        }
        self.inner().connector.check_transport(&config.imap)?;
        self.inner().smtp.check_transport(&config.smtp)?;
        if password.is_empty() {
            return Err(Error::invalid_config("password", "must not be empty"));
        }
        let max = self
            .inner()
            .limits
            .max_accounts_per_owner
            .saturating_add(self.more_accounts);
        let too_many = || {
            Error::Busy(format!(
                "the most accounts allowed per user ({max}) are already set up"
            ))
        };
        let owner = self.owner.clone();
        if self.db().read(move |s| s.accounts(&owner)).await?.len()
            >= usize::try_from(max).unwrap_or(usize::MAX)
        {
            return Err(too_many());
        }
        self.take_check()?;
        // The SMTP server is not contacted, but must pass the connect policy.
        self.inner()
            .smtp
            .vet(&config.smtp)
            .await
            .map_err(Error::connect("SMTP"))?;
        let folders = Box::pin(self.check_login(&config, &password)).await?;

        // From the insert to the stored password (or the removal after a
        // failure) runs in a task of its own: a caller that goes away (a
        // dropped request) cannot cut it in two and leave an account listed
        // without its password, or a password written after its account was
        // removed.
        let scope = self.clone();
        let stored = config.clone();
        let id =
            tokio::spawn(async move { scope.store_account(stored, folders, password, max).await })
                .await
                .map_err(|e| Error::Internal(format!("background task failed: {e}")))??
                .ok_or_else(too_many)?;
        tracing::info!(owner = %self.owner, account = %id, "account added");
        Ok(Account { id, config })
    }

    /// The store part of [`Self::add_account`]: stores the account, its folders
    /// and its password, or nothing (`None` when the owner has the most
    /// accounts allowed). Run in a task of its own, so it is never cut short.
    async fn store_account(
        &self,
        config: AccountConfig,
        folders: Vec<RemoteFolder>,
        password: Secret,
        max: u32,
    ) -> Result<Option<AccountId>> {
        let owner = self.owner.clone();
        let engine = self.engine.clone();
        let before_added = self.before_added.clone();
        let inserted = self
            .db()
            .call(move |s| {
                // The new account's gate is held exclusively from before the
                // account is committed (visible to anyone) until its password
                // is stored, or the account removed again: an operation started
                // as soon as the account is listed (a Sync right after a
                // sign-in added it) waits for the password instead of finding
                // none and failing as if it had been refused or deleted, and a
                // removal cannot leave the password behind. A fresh gate is
                // always free; should one be held anyway, it is waited for below.
                let Some((id, held)) = s.insert_account_then(&owner, &config, max, |id| {
                    if let Some(BeforeAdded(hook)) = &before_added {
                        hook(id)?;
                    }
                    Ok(engine.gate(id).ok().and_then(|gate| {
                        let life = gate.gate.life.clone().try_write_owned().ok()?;
                        Some((life, gate))
                    }))
                })?
                else {
                    return Ok(None);
                };
                // The account is committed: a failure from here on removes it
                // again (below), under its gate.
                let folders = s.replace_folders(id, &folders).map(drop);
                Ok(Some((id, held, folders)))
            })
            .await?;
        let Some((id, held, folders)) = inserted else {
            return Ok(None);
        };
        debug_assert!(held.is_some(), "the new account's gate was held already");
        // Lock order: the gate's lock is released before the gate reference.
        let held = if held.is_some() {
            held
        } else {
            // Not reachable today (nothing takes the gate of an account that
            // is not committed yet); if it ever is, the account is visible
            // before its gate is held, which this must not hide.
            tracing::warn!(account = %id, "the new account's gate was held already");
            if let Ok(gate) = self.engine.gate(id) {
                Some((gate.gate.life.clone().write_owned().await, gate))
            } else {
                None
            }
        };
        let saved = async {
            if held.is_none() {
                return Err(Error::Internal(
                    "the new account's gate could not be taken".into(),
                ));
            }
            folders?;
            // Never inherit secrets stored under this id before (a secret store
            // can outlive the database).
            self.secrets_delete_account(id).await?;
            self.secret_set(id, SecretKind::ImapPassword, password)
                .await
        }
        .await;
        if let Err(err) = saved {
            // Do not leave an account without credentials behind; still under
            // its gate, so an operation waiting for it finds the account gone,
            // not one without a password.
            let _ = self.secrets_delete_account(id).await;
            let owner = self.owner.clone();
            let _ = self.db().call(move |s| s.delete_account(&owner, id)).await;
            drop(held);
            return Err(err);
        }
        drop(held);
        Ok(Some(id))
    }

    pub(crate) async fn accounts(&self) -> Result<Vec<Account>> {
        let owner = self.owner.clone();
        let mut accounts = self.db().read(move |s| s.accounts(&owner)).await?;
        accounts.retain(|a| self.sees(a));
        Ok(accounts)
    }

    pub(crate) async fn set_password(&self, account: AccountId, password: Secret) -> Result<()> {
        if password.is_empty() {
            return Err(Error::invalid_config("password", "must not be empty"));
        }
        let access = self.access(account, Access::Shared).await?;
        let result = access
            .interruptible(self.secret_set(account, SecretKind::ImapPassword, password))
            .await;
        // A watcher signed in with the old password starts again.
        access
            .gate
            .gate
            .settings
            .send_modify(|n| *n = n.wrapping_add(1));
        result
    }

    pub(crate) async fn set_smtp_password(
        &self,
        account: AccountId,
        password: Option<Secret>,
    ) -> Result<()> {
        if password.as_ref().is_some_and(Secret::is_empty) {
            return Err(Error::invalid_config("smtp_password", "must not be empty"));
        }
        let access = self.access(account, Access::Shared).await?;
        access
            .interruptible(async {
                match password {
                    Some(p) => self.secret_set(account, SecretKind::SmtpPassword, p).await,
                    None => self.secret_delete(account, SecretKind::SmtpPassword).await,
                }
            })
            .await
    }

    pub(crate) async fn remove_password(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        let access = self.access(account, Access::Shared).await?;
        let result = access
            .interruptible(async {
                self.secret_delete(account, kind).await?;
                // The store checks its own deletes; read back once more so a store
                // that does not cannot leave the password behind unnoticed.
                if self.secret_get(account, kind).await?.is_some() {
                    return Err(Error::SecretStore(
                        "the password is still saved after removing it".into(),
                    ));
                }
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    kind = kind.as_str(),
                    "saved password removed"
                );
                Ok(())
            })
            .await;
        if kind == SecretKind::ImapPassword {
            // A watcher signed in with it ends; after the delete, so one that
            // starts again finds no password.
            access
                .gate
                .gate
                .settings
                .send_modify(|n| *n = n.wrapping_add(1));
        }
        result
    }

    pub(crate) async fn record_sync_outcome(
        &self,
        account: AccountId,
        outcome: SyncOutcome,
    ) -> Result<()> {
        // The scope's restriction first: an account it does not see is not found.
        self.account(account).await?;
        let owner = self.owner.clone();
        if self
            .db()
            .call(move |s| s.set_sync_outcome(&owner, account, outcome))
            .await?
        {
            Ok(())
        } else {
            Err(account_not_found(account))
        }
    }

    pub(crate) async fn sync_outcome(
        &self,
        account: AccountId,
    ) -> Result<Option<RecordedSyncOutcome>> {
        self.account(account).await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.sync_outcome(&owner, account))
            .await
    }

    /// Checks `config` (an account's settings with new servers) with the saved
    /// passwords: signs in to the IMAP server and reads its folder list, then
    /// signs in to the SMTP server (nothing is sent). Returns the folder list.
    async fn check_servers(
        &self,
        account: AccountId,
        config: &AccountConfig,
        limit: Duration,
    ) -> Result<std::result::Result<Vec<RemoteFolder>, ServerCheckFailure>> {
        let failed = |server: MailServer, err: &Error, sent: bool| {
            let failure = VerifyFailure {
                error: self.client_error(err),
                kind: VerifyFailure::of(err, sent),
            };
            tracing::info!(
                owner = %self.owner,
                account = %account,
                server = server.as_str(),
                code = failure.error.code.as_str(),
                stage = failure.kind.as_str(),
                "server check failed"
            );
            tracing::debug!(
                detail = %crate::error::server_text(&err.to_string()),
                "server check failure detail"
            );
            Ok(Err(ServerCheckFailure { server, failure }))
        };

        // Incoming: the saved password, then the folder list.
        let Some(password) = self.secret_get(account, SecretKind::ImapPassword).await? else {
            return failed(MailServer::Imap, &Error::MissingSecret(account.0), false);
        };
        let sent = std::sync::atomic::AtomicBool::new(false);
        let imap = async {
            let probe = Account {
                id: account,
                config: config.clone(),
            };
            let mut session = self.connect_imap(&probe).await?;
            sent.store(true, std::sync::atomic::Ordering::SeqCst);
            session.login(config.login_name(), &password).await?;
            let folders = session.list().await?;
            session.logout().await;
            check_folder_list(&folders)?;
            Ok(folders)
        };
        let folders = match tokio::time::timeout(limit, imap)
            .await
            .unwrap_or(Err(Error::Timeout("checking the incoming server")))
        {
            Ok(folders) => folders,
            Err(err) => {
                return failed(
                    MailServer::Imap,
                    &err,
                    sent.load(std::sync::atomic::Ordering::SeqCst),
                )
            }
        };
        drop(password);

        // Outgoing: the separate sending password, else the mailbox password.
        let password = match self.secret_get(account, SecretKind::SmtpPassword).await? {
            Some(p) => p,
            None => match self.secret_get(account, SecretKind::ImapPassword).await? {
                Some(p) => p,
                None => {
                    return failed(MailServer::Smtp, &Error::MissingSecret(account.0), false);
                }
            },
        };
        let sent = std::sync::atomic::AtomicBool::new(false);
        let smtp = async {
            let permit = self.inner().connections.acquire(&self.owner).await?;
            smtp_sign_in(
                &self.inner().smtp,
                &config.smtp,
                config.login_name(),
                &password,
                permit,
                &sent,
            )
            .await
        };
        match tokio::time::timeout(limit, smtp)
            .await
            .unwrap_or(Err(Error::Timeout("checking the outgoing server")))
        {
            Ok(()) => Ok(Ok(folders)),
            Err(err) => failed(
                MailServer::Smtp,
                &err,
                sent.load(std::sync::atomic::Ordering::SeqCst),
            ),
        }
    }

    pub(crate) async fn update_servers(
        &self,
        account: AccountId,
        imap: crate::config::ServerEndpoint,
        smtp: crate::config::ServerEndpoint,
        limit: Duration,
    ) -> Result<ServerUpdate> {
        let current = self.account(account).await?;
        let mut config = current.config.clone();
        config.imap = imap;
        config.smtp = smtp;
        config.validate()?;
        if self
            .imap_only
            .as_deref()
            .is_some_and(|only| config.imap.fingerprint() != only)
        {
            return Err(Error::invalid_config(
                "imap",
                "must be the mail server this sign-in was checked against",
            ));
        }
        self.inner().connector.check_transport(&config.imap)?;
        self.inner().smtp.check_transport(&config.smtp)?;
        self.take_check()?;
        let folders = match Box::pin(self.check_servers(account, &config, limit)).await? {
            Ok(folders) => folders,
            Err(failure) => return Ok(ServerUpdate::CheckFailed(failure)),
        };

        // A new mail host ends the account's calendar and contacts (DAV)
        // discovery or sync, and none starts until the change is saved: it
        // talks to the old host, and its data is dropped with the change.
        // Waited for at most `limit`, like the sync below.
        let _dav = if same_host(&current.config.imap.host, &config.imap.host) {
            None
        } else {
            Some(dav::DavClaim::take_over(&self.engine.inner, account, limit).await?)
        };
        // Saved with no sync running: a sync of the old server must not store
        // its mail under the new one. A running sync is waited for at most
        // `limit` (the check's time limit, not the sync timeout): the host may
        // hold its own locks for this call, and a sync can run for minutes.
        let access = self.access(account, Access::SyncWaitFor(limit)).await?;
        let owner = self.owner.clone();
        let (imap, smtp) = (config.imap, config.smtp);
        // Written from the account as stored now, read under the store's
        // writer in the same call: a change made meanwhile (a filter server
        // set while the servers were checked) is kept, never undone by this
        // older copy. Only the IMAP and SMTP servers change, and with a new
        // IMAP host the filter server goes back to the default (the new IMAP
        // host): the saved password must not keep going to a custom filter
        // host chosen for the old one.
        let saved = access
            .interruptible(self.db().call(move |s| {
                let Some(current) = s.account(&owner, account)? else {
                    return Ok(None);
                };
                let mut stored = current.config;
                let mail_removed = !same_host(&stored.imap.host, &imap.host);
                stored.imap = imap;
                stored.smtp = smtp;
                if mail_removed {
                    stored.filters = None;
                }
                // Only the Mailcow server the account was set up for is known
                // to add its own verdict to every message (Always Load).
                if mail_removed || !stored.has_mailcow_layout() {
                    stored.made_for_mailcow = false;
                }
                stored.validate()?;
                let fresh = mail_removed.then_some(folders);
                Ok(
                    s.update_account_servers(&owner, account, &stored, fresh.as_deref())?
                        .then_some((stored, mail_removed)),
                )
            }))
            .await?;
        // A watcher of the old servers ends and waits for a sync of the new
        // ones to tell whether they offer IDLE.
        self.forget_idle(account);
        access
            .gate
            .gate
            .settings
            .send_modify(|n| *n = n.wrapping_add(1));
        drop(access);
        let Some((config, mail_removed)) = saved else {
            return Err(account_not_found(account));
        };
        if mail_removed {
            self.inner().html_cache.forget_owner(&self.owner);
            self.inner().kept_loads.forget_owner(&self.owner);
        }
        tracing::info!(
            owner = %self.owner,
            account = %account,
            mail_removed,
            "account servers changed"
        );
        Ok(ServerUpdate::Saved {
            account: Account {
                id: account,
                config,
            },
            mail_removed,
        })
    }

    pub(crate) async fn remove_account(&self, account: AccountId) -> Result<()> {
        // Ownership first: another owner's account is never signalled or locked.
        self.account(account).await?;
        let gate = self.engine.gate(account)?;
        gate.gate.removing.send_replace(true);
        let result = {
            let _exclusive = gate.gate.life.write().await;
            self.remove_account_locked(account).await
        };
        if result.is_ok() {
            if let Ok(mut gates) = self.inner().gates.lock() {
                if gates
                    .get(&account)
                    .is_some_and(|g| Arc::ptr_eq(g, &gate.gate))
                {
                    gates.remove(&account);
                }
            }
        } else {
            gate.gate.removing.send_replace(false);
        }
        result
    }

    async fn remove_account_locked(&self, id: AccountId) -> Result<()> {
        self.account(id).await?;
        // Secrets first: once they are gone nothing can log in as this account,
        // even if deleting the data fails.
        self.secrets_delete_account(id).await?;
        let owner = self.owner.clone();
        if !self
            .db()
            .call(move |s| s.delete_account(&owner, id))
            .await?
        {
            return Err(account_not_found(id));
        }
        self.inner().html_cache.forget_owner(&self.owner);
        self.inner().kept_loads.forget_owner(&self.owner);
        self.forget_contacts_run(id);
        self.forget_calendar_run(id);
        self.forget_idle(id);
        tracing::info!(owner = %self.owner, account = %id, "account removed");
        Ok(())
    }

    // ----------------------------------------------------------------- folders

    pub(crate) async fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>> {
        let owner = self.owner.clone();
        let only = self.imap_only.clone();
        let hidden = self.hidden.clone();
        self.db()
            .read(move |s| {
                if !s
                    .account(&owner, account)?
                    .is_some_and(|a| visible(only.as_deref(), hidden.as_deref(), &a))
                {
                    return Err(account_not_found(account));
                }
                s.folders(&owner, account)
            })
            .await
    }

    /// Fails with `not_found` unless this scope sees the account `account` (a
    /// no-op without a restriction).
    async fn check_visible(&self, account: AccountId, not_found: Error) -> Result<()> {
        if !self.restricted() {
            return Ok(());
        }
        self.account(account).await.map(drop).map_err(|_| not_found)
    }

    // -------------------------------------------------------------------- sync

    pub(crate) async fn sync_account(&self, account_id: AccountId) -> Result<AccountSyncReport> {
        let access = self.access(account_id, Access::Sync).await?;
        let result = access
            .interruptible(
                self.engine
                    .time_limited(Box::pin(self.sync_account_locked(&access.account))),
            )
            .await;
        self.after_account_sync(account_id, &result);
        result
    }

    /// [`Self::sync_account`] for a background sync: the same work under the
    /// same locks and limits, ended as busy as soon as a mail action or a
    /// Sent-folder save of the account waits for it. What was synced until
    /// then is kept, as when a sync reaches its time limit.
    pub(crate) async fn sync_account_in_background(
        &self,
        account_id: AccountId,
    ) -> Result<AccountSyncReport> {
        let access = self.access(account_id, Access::Background).await?;
        let mut yielding = access
            .yielding
            .clone()
            .ok_or_else(|| Error::Internal("a background sync without its signal".into()))?;
        let work = access.interruptible(
            self.engine
                .time_limited(Box::pin(self.sync_account_locked(&access.account))),
        );
        // Read with the lock held: work already waiting for it ends this at
        // once; work that came and went before does not.
        tokio::select! {
            result = work => {
                self.after_account_sync(account_id, &result);
                result
            }
            // The gate (and so the sender) lives as long as `access`. Giving way
            // is not a failure of the sync: the display outcomes are kept.
            _ = yielding.wait_for(|waiting| *waiting > 0) => {
                // What it synced until then is kept.
                self.note_change(account_id);
                Err(Error::Busy(
                    "the background sync gave way to other work on the account".into(),
                ))
            }
        }
    }

    /// How often the remembered display outcomes were dropped (tests).
    #[cfg(test)]
    pub(crate) fn html_flushes(&self) -> u64 {
        self.inner().html_cache.epoch()
    }

    /// Notes that a sync of `account` may have changed stored mail
    /// ([`OwnerHandle::change_marker`]).
    fn note_change(&self, account: AccountId) {
        let mut map = self
            .inner()
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = map.entry(account).or_insert(0);
        *n = n.wrapping_add(1);
    }

    /// The sum of the change counts of `accounts`, from the engine's base.
    pub(crate) fn change_marker_of(&self, accounts: &[AccountId]) -> u64 {
        let map = self
            .inner()
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        accounts.iter().fold(self.inner().changes_base, |sum, a| {
            sum.wrapping_add(map.get(a).copied().unwrap_or(0))
        })
    }

    /// After an account sync: messages may have gone, so the remembered display
    /// outcomes are dropped; one that changed stored mail (or failed part-way,
    /// keeping what it synced) moves the account's change marker on.
    fn after_account_sync(&self, account: AccountId, result: &Result<AccountSyncReport>) {
        if result.as_ref().map_or(true, |r| {
            r.removed_folders > 0
                || r.folders.iter().any(|f| {
                    f.new_messages > 0 || f.flag_updates > 0 || f.removed > 0 || f.uidvalidity_reset
                })
        }) {
            self.note_change(account);
        }
        if result.as_ref().map_or(true, |r| {
            r.removed_folders > 0
                || !r.failed.is_empty()
                || r.folders
                    .iter()
                    .any(|f| f.removed > 0 || f.uidvalidity_reset)
        }) {
            self.inner().html_cache.forget_owner(&self.owner);
            self.inner().kept_loads.forget_owner(&self.owner);
        }
    }

    async fn folder_path(&self, folder: FolderId) -> Result<String> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.folder_path(&owner, folder))
            .await?
            .ok_or_else(|| folder_not_found(folder))
    }

    async fn sync_account_locked(&self, account: &Account) -> Result<AccountSyncReport> {
        let account_id = account.id;
        let limits = &self.inner().limits;
        let budget = SyncBudget::new(limits.sync_budget);
        let mut session = self.login(account).await?;
        self.note_idle(account_id, session.has("IDLE"));
        session.enable_qresync().await?;
        let remote = session.list().await?;
        check_folder_list(&remote)?;
        let removed_folders = self
            .db()
            .call(move |s| s.replace_folders(account_id, &remote))
            .await?;
        let owner = self.owner.clone();
        let folders = self
            .db()
            .read(move |s| s.folders(&owner, account_id))
            .await?;

        // Draft removals still to be done (after a send or a save whose
        // removal failed), each checked again, before the folders are read:
        // the sync then shows the result.
        self.retire_pending(&mut session, account_id).await;
        let mut report = AccountSyncReport {
            account_id,
            folders: Vec::new(),
            failed: Vec::new(),
            deferred: Vec::new(),
            removed_folders,
        };
        for (index, folder) in folders.into_iter().filter(|f| f.selectable).enumerate() {
            if index > 0 && budget.exhausted() {
                report.deferred.push(folder.id);
                continue;
            }
            let path = self.folder_path(folder.id).await?;
            match sync_folder(
                &mut session,
                self.db(),
                folder.id,
                &path,
                budget,
                limits.max_messages_per_account,
            )
            .await
            {
                Ok(r) => {
                    // What the read-write open said about tags (read-only, D8).
                    self.inner()
                        .keyword_rules
                        .note_synced(folder.id, session.keyword_rules());
                    report.folders.push(r);
                }
                // A broken connection fails all remaining folders; stop early.
                Err(err) if err.breaks_connection() => return Err(err),
                Err(err) => {
                    tracing::warn!(
                        owner = %self.owner,
                        folder = %folder.id,
                        error = %err,
                        "folder sync failed"
                    );
                    report.failed.push(FolderFailure {
                        folder_id: folder.id,
                        error: self.client_error(&err),
                    });
                }
            }
        }
        if !report.deferred.is_empty() {
            tracing::info!(
                owner = %self.owner,
                account = %account_id,
                deferred = report.deferred.len(),
                "sync time budget used up; remaining folders deferred"
            );
        }
        session.logout().await;
        Ok(report)
    }

    pub(crate) async fn sync_folder(&self, folder: FolderId) -> Result<FolderSyncReport> {
        let owner = self.owner.clone();
        let (info, path) = self
            .db()
            .read(move |s| Ok((s.folder(&owner, folder)?, s.folder_path(&owner, folder)?)))
            .await?;
        let (Some(info), Some(path)) = (info, path) else {
            return Err(folder_not_found(folder));
        };
        self.check_visible(info.account_id, folder_not_found(folder))
            .await?;
        if !info.selectable {
            return Err(Error::CommandFailed {
                command: "SELECT",
                code: None,
                reason: "the folder cannot hold messages".into(),
            });
        }
        let access = self.access(info.account_id, Access::Sync).await?;
        let work = async {
            let mut session = self.login(&access.account).await?;
            session.enable_qresync().await?;
            let limits = &self.inner().limits;
            let budget = SyncBudget::new(limits.sync_budget);
            let report = sync_folder(
                &mut session,
                self.db(),
                folder,
                &path,
                budget,
                limits.max_messages_per_account,
            )
            .await?;
            self.inner()
                .keyword_rules
                .note_synced(folder, session.keyword_rules());
            session.logout().await;
            Ok(report)
        };
        let result = access
            .interruptible(self.engine.time_limited(Box::pin(work)))
            .await;
        if result.as_ref().map_or(true, |r| {
            r.new_messages > 0 || r.flag_updates > 0 || r.removed > 0 || r.uidvalidity_reset
        }) {
            self.note_change(info.account_id);
        }
        // Messages may have gone: drop the remembered display outcomes.
        if result
            .as_ref()
            .map_or(true, |r| r.removed > 0 || r.uidvalidity_reset)
        {
            self.inner().html_cache.forget_owner(&self.owner);
            self.inner().kept_loads.forget_owner(&self.owner);
        }
        result
    }

    // ----------------------------------------------------------- conversations

    pub(crate) async fn list_conversations(
        &self,
        folder: FolderId,
        paging: Paging,
    ) -> Result<ConversationPage> {
        let owner = self.owner.clone();
        let info = self
            .db()
            .read(move |s| s.folder(&owner, folder))
            .await?
            .ok_or_else(|| folder_not_found(folder))?;
        if self.restricted() {
            self.check_visible(info.account_id, folder_not_found(folder))
                .await?;
        }
        let drafts = self
            .find_drafts_folder(info.account_id)
            .await?
            .is_some_and(|d| d.folder.id == folder);
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.conversations_listing(&owner, folder, paging, drafts))
            .await?
            .ok_or_else(|| folder_not_found(folder))
    }

    pub(crate) async fn search(&self, query: SearchQuery) -> Result<SearchPage> {
        let limits = &self.inner().limits;
        let terms = search::search_terms(
            &query.text,
            limits.max_search_chars,
            limits.max_search_words,
        )?;
        let filters = search::check_search_filters(
            query.filters.clone(),
            limits.max_search_chars,
            limits.max_search_words,
        )?;
        // No page reaches past the first 1,000 results (search.html D17).
        if query.paging.offset >= crate::model::SEARCH_MAX_RESULTS {
            return Err(Error::invalid_config(
                "search.offset",
                format!(
                    "must be below {}: add words or filters",
                    crate::model::SEARCH_MAX_RESULTS
                ),
            ));
        }
        let paging = Paging {
            offset: query.paging.offset,
            limit: query
                .paging
                .limit
                .clamp(1, limits.max_search_results)
                .min(crate::model::SEARCH_MAX_RESULTS - query.paging.offset),
        };
        // Blank words and no filter: nothing to search for. Words that hold
        // no letter or digit find nothing (as before), filters or not.
        let blank = query.text.trim().is_empty();
        let nothing = if blank {
            !filters.is_set()
        } else {
            terms.is_none()
        };
        let include_all_scopes = query.include_junk_and_trash;
        let sort = query.sort;
        // The accounts searched: the one asked for, or all of the owner's that
        // this scope sees. One lookup decides "not found" for another owner's
        // account and a missing one alike.
        let accounts: Vec<AccountId> = match query.account {
            Some(id) => vec![self.account(id).await?.id],
            None => self.accounts().await?.into_iter().map(|a| a.id).collect(),
        };
        let owner = self.owner.clone();
        let timeout = limits.search_timeout;
        let cancel = query.control.flag();
        // Whatever the caller holds for this search lives as long as its store
        // work: it moves into the blocking task, which runs to the end even if
        // the caller stops waiting (and is dropped with the closure if the work
        // never starts).
        let held = query.control.take_held();
        self.db()
            .read(move |s| {
                let _held = held;
                #[cfg(test)]
                search_gate::pass(&owner);
                let (folder, scope) = match query.folder {
                    Some(id) => {
                        let folder = s
                            .folder(&owner, id)?
                            .filter(|f| accounts.contains(&f.account_id))
                            .ok_or_else(|| folder_not_found(id))?;
                        (Some(id), Some(ThreadScope::of(folder.role)))
                    }
                    None if include_all_scopes => (None, None),
                    None => (None, Some(ThreadScope::Regular)),
                };
                // Each folder of the folder filter is the owner's, in one of
                // the searched accounts: another owner's id is "not found",
                // exactly like one that does not exist.
                for &id in &filters.folders {
                    s.folder(&owner, id)?
                        .filter(|f| accounts.contains(&f.account_id))
                        .ok_or_else(|| folder_not_found(id))?;
                }
                if nothing {
                    return Ok(SearchPage {
                        items: Vec::new(),
                        total: 0,
                        paging,
                        accounts: Vec::new(),
                    });
                }
                s.search(
                    &owner,
                    &StoreSearch {
                        terms: terms.as_ref(),
                        accounts: &accounts,
                        folder,
                        scope,
                        filters: &filters,
                        sort,
                        paging,
                        timeout,
                        cancel: Some(cancel),
                    },
                )
            })
            .await
    }

    pub(crate) async fn conversation(&self, id: ConversationId) -> Result<Conversation> {
        let owner = self.owner.clone();
        let not_found = || Error::NotFound {
            what: "conversation",
            id: id.0,
        };
        let conversation = self
            .db()
            .read(move |s| s.conversation(&owner, id))
            .await?
            .ok_or_else(not_found)?;
        self.check_visible(conversation.account_id, not_found())
            .await?;
        Ok(conversation)
    }

    pub(crate) async fn message(&self, id: MessageId) -> Result<MessageSummary> {
        let owner = self.owner.clone();
        let message = self
            .db()
            .read(move |s| s.message(&owner, id))
            .await?
            .ok_or_else(|| message_not_found(id))?;
        self.check_visible(message.account_id, message_not_found(id))
            .await?;
        Ok(message)
    }

    pub(crate) async fn fetch_body(&self, id: MessageId) -> Result<MessageBody> {
        /// The file names of a parsed body's attachments (search.html D29).
        fn attachment_file_names(body: &MessageBody) -> Vec<String> {
            body.attachments
                .iter()
                .filter_map(|a| a.filename.clone())
                .collect()
        }
        match self.load_message(id).await? {
            Loaded::Cached(raw) => {
                let body = blocking(move || parse_message(id, &raw)).await?.body;
                // A body cached before the search index existed has no search
                // text yet: record it now (a no-op otherwise).
                let text = search::body_text(&body);
                let names = attachment_file_names(&body);
                self.db()
                    .call(move |s| {
                        s.fill_search_text(id, &text)?;
                        s.fill_attachment_names(id, &names)
                    })
                    .await?;
                Ok(body)
            }
            Loaded::Downloaded(_, parsed) => {
                // Opened for the first time: its attachment file names go
                // into the search index if sync did not record them.
                let names = attachment_file_names(&parsed.body);
                self.db()
                    .call(move |s| s.fill_attachment_names(id, &names))
                    .await?;
                Ok(parsed.body)
            }
        }
    }

    pub(crate) async fn fetch_attachment(
        &self,
        id: MessageId,
        index: u32,
    ) -> Result<AttachmentContent> {
        let raw = match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        let limit = self.inner().limits.max_attachment_download_size;
        blocking(move || extract_attachment(&raw, index, limit))
            .await?
            .ok_or(Error::NotFound {
                what: "attachment",
                id: i64::from(index),
            })
    }

    pub(crate) async fn attachments_archive(
        &self,
        id: MessageId,
    ) -> Result<crate::save_all::AttachmentsArchive> {
        use crate::save_all::{archive_files, ARCHIVE_FILENAME};
        let raw = match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        // The ZIP's files together are never more than one attachment may be,
        // so a ZIP holds no more of the server's memory than one download.
        let limit = crate::pictures::MAX_ARCHIVE_BYTES
            .min(self.inner().limits.max_attachment_download_size);
        // The message is dropped with this closure, before the ZIP is built.
        let files = blocking(move || archive_files(&raw, limit)).await?;
        let entries = u32::try_from(files.files.len()).unwrap_or(u32::MAX);
        let left_out = files.left_out;
        let entries_files = files.files;
        let data = blocking(move || crate::pictures::store_zip(&entries_files)).await?;
        Ok(crate::save_all::AttachmentsArchive {
            filename: ARCHIVE_FILENAME.to_owned(),
            data,
            entries,
            left_out,
        })
    }

    pub(crate) async fn render_html(&self, id: MessageId) -> Result<MessageHtml> {
        self.render_frame_html(id, crate::pictures::FrameOptions::default())
            .await
    }

    /// The remembered (or new) outcome of message `id` as HTML, with its
    /// embedded pictures held back when `held` (Junk).
    async fn remembered_html(&self, id: MessageId, held: bool) -> Result<MessageHtml> {
        let outcome = match self.html_outcome(id, true, held).await? {
            Remembered::Outcome(outcome) => outcome,
            // Only asked for when the HTML is not needed.
            Remembered::ShownNotKept { .. } => {
                return Err(Error::Internal("sanitised HTML was not kept".into()))
            }
        };
        Ok(MessageHtml {
            message_id: id,
            outcome,
        })
    }

    /// Whether `folder` (of this owner) is the account's Junk folder.
    async fn is_junk(&self, folder: FolderId) -> Result<bool> {
        let owner = self.owner.clone();
        let folder = self.db().read(move |s| s.folder(&owner, folder)).await?;
        Ok(folder.is_some_and(|f| f.role == Some(FolderRole::Junk)))
    }

    pub(crate) async fn load_remote_images(
        &self,
        id: MessageId,
    ) -> Result<crate::remote_images::RemoteImagesReport> {
        use crate::remote_images::{report, Kept, LOAD_SLOT_WAIT};
        // The single owner-scoped lookup (also within a restricted scope).
        let summary = self.message(id).await?;
        if self.is_junk(summary.folder_id).await? {
            return Err(Error::Refused(crate::pictures::REFUSED_IN_JUNK.into()));
        }
        let inner = self.inner();
        let _claim = inner.load_claims.claim(&self.owner).ok_or_else(|| {
            Error::Busy("the images of another message of yours are being loaded".into())
        })?;
        // An account removed meanwhile: this load keeps nothing.
        let epoch = inner.kept_loads.epoch();
        // No HTML, or HTML that is not shown: nothing to load. The message is
        // downloaded and sanitised before one of the engine's load slots is
        // taken, so a slow mail server never holds one.
        let Remembered::Outcome(HtmlOutcome::Shown(blocked)) =
            self.html_outcome(id, true, false).await?
        else {
            return Ok(crate::remote_images::RemoteImagesReport::default());
        };
        if blocked.remote_images_blocked == 0 {
            return Ok(report(&blocked, &HashMap::new(), None, false));
        }
        let _slot = tokio::time::timeout(LOAD_SLOT_WAIT, inner.load_slots.clone().acquire_owned())
            .await
            .map_err(|_| Error::Busy("many messages' images are being loaded".into()))?
            .map_err(|_| Error::Internal("image limiter closed".into()))?;
        let kept = inner.kept_loads.take(&self.owner, id);
        let (mut pictures, mut asked, at, earlier) = kept.map_or_else(
            || (HashMap::new(), false, None, None),
            |k| (k.pictures, k.asked, Some(k.at), k.document),
        );
        let (mut failures, fetched_asked) = self.fetch_missing(&blocked, &mut pictures).await;
        asked |= fetched_asked;
        // Not fetched at all (a task that ended without a result).
        for source in &blocked.remote_sources {
            if !pictures.contains_key(&source.address) {
                failures
                    .entry(source.address.clone())
                    .or_insert(crate::remote_images::PictureFailure::Unreachable);
            }
        }
        let remote: Vec<(String, Vec<u8>)> = blocked
            .remote_sources
            .iter()
            .filter_map(|s| {
                pictures
                    .get(&s.address)
                    .map(|p| (s.address.clone(), p.as_ref().clone()))
            })
            .collect();
        let document = match self.document_with_pictures(id, remote).await {
            Ok(document) => document,
            Err(e) => {
                // The pictures fetched (now and before) and whether a site was
                // asked are kept, with the document shown so far: Try Again
                // then fetches only what is still missing.
                inner.kept_loads.put(
                    Kept {
                        owner: self.owner.clone(),
                        message: id,
                        at: at.unwrap_or_else(std::time::Instant::now),
                        pictures,
                        asked,
                        document: earlier,
                    },
                    epoch,
                );
                return Err(e);
            }
        };
        let outcome = report(&blocked, &failures, document.as_deref(), asked);
        inner.kept_loads.put(
            Kept {
                owner: self.owner.clone(),
                message: id,
                at: std::time::Instant::now(),
                pictures,
                asked,
                document,
            },
            epoch,
        );
        Ok(outcome)
    }

    /// Fetches the pictures `blocked` lists that are not in `pictures` yet
    /// (Try Again: only those), within the owner's requests left this minute,
    /// and adds them to `pictures`. Returns why the others failed, by address,
    /// and whether any site was asked.
    async fn fetch_missing(
        &self,
        blocked: &crate::html::SafeHtml,
        pictures: &mut HashMap<String, Arc<Vec<u8>>>,
    ) -> (HashMap<String, crate::remote_images::PictureFailure>, bool) {
        let inner = self.inner();
        // Only the addresses the sanitiser listed from the stored message.
        let missing: Vec<String> = blocked
            .remote_sources
            .iter()
            .filter(|s| !pictures.contains_key(&s.address))
            .map(|s| s.address.clone())
            .collect();
        let limits = &inner.limits;
        let kept_bytes: usize = pictures.values().map(|p| p.len()).sum();
        // One load per owner runs at a time, so nothing else spends the
        // owner's requests meanwhile.
        let allowed = inner.picture_budget.left(&self.owner);
        let fetched = inner
            .pictures
            .fetch_all(
                missing,
                limits.max_html_image_size,
                limits.max_html_images_total.saturating_sub(kept_bytes),
                allowed,
            )
            .await;
        // Spent at once, whatever happens next.
        inner.picture_budget.spend(&self.owner, fetched.requests);
        let mut failures = HashMap::new();
        for (address, result) in fetched.results {
            match result {
                Ok(bytes) => {
                    pictures.insert(address, Arc::new(bytes));
                }
                Err(failure) => {
                    failures.insert(address, failure);
                }
            }
        }
        (failures, fetched.asked)
    }

    /// Message `id` sanitised again with the fetched pictures `remote`
    /// (`None` when there are none, or it is not shown).
    async fn document_with_pictures(
        &self,
        id: MessageId,
        remote: Vec<(String, Vec<u8>)>,
    ) -> Result<Option<Arc<crate::html::SafeHtml>>> {
        if remote.is_empty() {
            return Ok(None);
        }
        let raw = match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        Ok(
            match self
                .sanitise_now(raw, remote, Box::new(|_| {}), FrameMode::Normal)
                .await?
            {
                HtmlOutcome::Shown(safe) => Some(Arc::new(safe)),
                HtmlOutcome::NoHtml | HtmlOutcome::NotShown(_) => None,
            },
        )
    }

    pub(crate) async fn render_html_with_images(&self, id: MessageId) -> Result<MessageHtml> {
        self.render_frame_html(
            id,
            crate::pictures::FrameOptions {
                with_images: true,
                ..Default::default()
            },
        )
        .await
    }

    /// The document of the owner's kept Load Images of message `id` (never
    /// for a message in Junk, also for pictures loaded before it was moved
    /// there: the caller checks).
    fn kept_document(&self, id: MessageId) -> Option<MessageHtml> {
        self.inner()
            .kept_loads
            .document(&self.owner, id)
            .map(|safe| MessageHtml {
                message_id: id,
                outcome: HtmlOutcome::Shown(safe.as_ref().clone()),
            })
    }

    pub(crate) async fn html_status(&self, id: MessageId) -> Result<HtmlStatus> {
        // The single owner-scoped lookup (also within a restricted scope).
        let summary = self.message(id).await?;
        let held = self.is_junk(summary.folder_id).await?;
        Ok(match self.html_outcome(id, false, held).await? {
            Remembered::Outcome(HtmlOutcome::NoHtml) => HtmlStatus::NoHtml,
            Remembered::Outcome(HtmlOutcome::NotShown(problem)) => HtmlStatus::NotShown(problem),
            Remembered::Outcome(HtmlOutcome::Shown(safe)) => HtmlStatus::Shown {
                remote_images_blocked: safe.remote_images_blocked,
                images_removed: safe.images_removed,
            },
            Remembered::ShownNotKept {
                remote_images_blocked,
                images_removed,
            } => HtmlStatus::Shown {
                remote_images_blocked,
                images_removed,
            },
        })
    }

    /// The outcome of sanitising message `id`: remembered ([`HtmlCache`]), or
    /// sanitised now within the owner's and the engine's display limits. With
    /// `need_html`, never [`Remembered::ShownNotKept`]. With `held` (Junk),
    /// the embedded pictures are held back ([`FrameMode::Held`]), and the
    /// outcome is remembered apart from the ordinary one.
    async fn html_outcome(&self, id: MessageId, need_html: bool, held: bool) -> Result<Remembered> {
        // Taken before the message is loaded: if entries are flushed after
        // this (an account removed), the outcome is not remembered.
        let epoch = self.inner().html_cache.epoch();
        let raw = match self.load_message(id).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        let inner = self.inner();
        let cache = inner.html_cache.clone();
        let (raw, version) = blocking(move || {
            let version = cache.version(&raw);
            Ok((raw, if held { version.held() } else { version }))
        })
        .await?;
        if let Some(found) = inner.html_cache.get(&self.owner, id, version) {
            if !(need_html && matches!(found, Remembered::ShownNotKept { .. })) {
                return Ok(found);
            }
        }
        let remember = remember_html_outcome(
            inner.html_cache.clone(),
            inner.html_starts.clone(),
            self.owner.clone(),
            id,
            version,
            epoch,
        );
        let mode = if held {
            FrameMode::Held
        } else {
            FrameMode::Normal
        };
        let outcome = self
            .sanitise_now(raw, Vec::new(), Box::new(remember), mode)
            .await?;
        Ok(Remembered::Outcome(outcome))
    }

    /// Sanitises the complete message `raw` now, with the pictures fetched
    /// for its remote images (`remote`, see [`crate::html::sanitize_with`];
    /// empty: blocked), within the owner's and the engine's display limits.
    /// `done` sees the outcome when the work has really ended, also when this
    /// call stopped waiting for it.
    pub(crate) async fn sanitise_now(
        &self,
        raw: Vec<u8>,
        remote: Vec<(String, Vec<u8>)>,
        done: Box<dyn FnOnce(&HtmlOutcome) + Send + 'static>,
        mode: FrameMode,
    ) -> Result<HtmlOutcome> {
        let inner = self.inner();
        let busy = |what: &str| Error::Busy(what.into());
        let running = HtmlRunning::claim(
            &inner.html_running,
            &self.owner,
            inner.limits.max_html_renders_per_owner,
        )
        .ok_or_else(|| busy("other messages of yours are being prepared for display"))?;
        let started = inner
            .html_starts
            .lock()
            .map_err(|_| Error::Internal("display limiter poisoned".into()))?
            .try_take(&self.owner, Instant::now());
        if !started {
            return Err(busy(
                "you opened many messages in a short time; their formatting is shown again \
                 in a moment",
            ));
        }
        let permit = tokio::time::timeout(
            inner.limits.connection_wait.min(HTML_SLOT_WAIT),
            inner.html_renders.clone().acquire_owned(),
        )
        .await
        .map_err(|_| busy("too many messages are being prepared for display"))?
        .map_err(|_| Error::Internal("display limiter closed".into()))?;
        let (limits, memory) = mode.limits(&inner.limits);
        let budget = inner.limits.html_time_budget;
        let remember = done;
        // The work keeps its slots until it has really ended (with a worker
        // process: until the worker has been reaped), and remembers its
        // outcome itself, also when this call stops waiting for it.
        let (work, wait) = match inner.html_worker.clone() {
            HtmlWorker::InProcess => (
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let _running = running;
                    let outcome =
                        sanitized_html(&raw, remote, limits, std::time::Instant::now() + budget)?;
                    remember(&outcome);
                    Ok::<_, Error>(outcome)
                }),
                budget + HTML_WAIT_GRACE,
            ),
            HtmlWorker::Process(command) => {
                (
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _running = running;
                        let deadline = std::time::Instant::now() + budget;
                        let prepared =
                            blocking(move || prepare_html(&raw, limits, deadline)).await?;
                        let outcome = match prepared {
                            HtmlPrepared::Done(outcome) => outcome,
                            HtmlPrepared::Sanitise(mut input) => {
                                input.remote = remote;
                                // Not started: not remembered, so the next
                                // display tries again.
                                match crate::html_worker::run(
                                    &command, &input, limits, memory, deadline,
                                )
                                .await
                                .map_err(|_| crate::html_worker::unavailable())?
                                {
                                    Ok(safe) => HtmlOutcome::Shown(safe),
                                    Err(problem) => HtmlOutcome::NotShown(problem),
                                }
                            }
                        };
                        remember(&outcome);
                        Ok::<_, Error>(outcome)
                    }),
                    // The worker is killed at the deadline plus its grace; one
                    // more for killing and reaping it.
                    budget + crate::html_worker::KILL_GRACE + HTML_WAIT_GRACE,
                )
            }
        };
        let outcome = match tokio::time::timeout(wait, work).await {
            Ok(Ok(result)) => result?,
            Ok(Err(e)) => return Err(Error::Internal(format!("background task failed: {e}"))),
            Err(_) => HtmlOutcome::NotShown(HtmlProblem::TimedOut),
        };
        Ok(outcome)
    }

    /// The complete message: from the body cache, or downloaded (and cached)
    /// like [`OwnerHandle::fetch_body`] does.
    async fn load_message(&self, id: MessageId) -> Result<Loaded> {
        if self.restricted() {
            // Before the cache: a cached body of an account this scope does not
            // see is not found, like any other part of that account.
            self.message(id).await?;
        }
        let owner = self.owner.clone();
        if let Some(raw) = self.db().call(move |s| s.raw_body(&owner, id)).await? {
            return Ok(Loaded::Cached(raw));
        }
        let owner = self.owner.clone();
        let location = self
            .db()
            .read(move |s| s.message_location(&owner, id))
            .await?
            .ok_or_else(|| message_not_found(id))?;
        let limit = self.inner().limits.max_body_size;
        if usize::try_from(location.size).unwrap_or(usize::MAX) > limit {
            return Err(Error::BodyTooLarge {
                size: u64::from(location.size),
                limit: u64::try_from(limit).unwrap_or(u64::MAX),
            });
        }
        let access = self.access(location.account_id, Access::Shared).await?;
        let account_slots = access.gate.gate.bodies.clone();
        let engine_slots = self.inner().body_fetches.clone();
        access
            .interruptible(async {
                let closed = |_| Error::Internal("download limiter closed".into());
                let _account_slot = account_slots.acquire_owned().await.map_err(closed)?;
                let _engine_slot = engine_slots.acquire_owned().await.map_err(closed)?;
                Box::pin(self.download_body(&access.account, id, location)).await
            })
            .await
    }

    async fn download_body(
        &self,
        account: &Account,
        id: MessageId,
        location: MessageLocation,
    ) -> Result<Loaded> {
        let mut session = self.login(account).await?;
        let selected = session.examine(&location.folder_path).await?;
        if selected.uidvalidity != location.uidvalidity {
            session.logout().await;
            return Err(Error::CommandFailed {
                command: "EXAMINE",
                code: None,
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        let raw = session
            .fetch_full_body(location.uid, self.inner().limits.max_body_size)
            .await?;
        session.logout().await;
        let raw = raw.ok_or_else(|| message_not_found(id))?;
        let (parsed, raw) = blocking(move || {
            let parsed = parse_message(id, &raw)?;
            Ok((parsed, raw))
        })
        .await?;
        let has_attachments = parsed.has_attachments;
        let snippet = parsed.snippet.clone();
        let text = search::body_text(&parsed.body);
        let quota = self.inner().limits.body_cache_per_account;
        let (stored, raw) = self
            .db()
            .call(move |s| {
                let stored = s.store_body(
                    id,
                    &location,
                    &raw,
                    has_attachments,
                    snippet.as_deref(),
                    &text,
                    quota,
                )?;
                Ok((stored, raw))
            })
            .await?;
        if !stored {
            return Err(message_not_found(id));
        }
        Ok(Loaded::Downloaded(raw, parsed))
    }

    // ----------------------------------------------------------------- sending

    pub(crate) async fn send_message(
        &self,
        account: AccountId,
        draft: Draft,
        key: Option<IdempotencyKey>,
    ) -> Result<SendOutcome> {
        // A draft whose scheduled send is going out right now is not sent
        // again by hand (re-review E4).
        self.refuse_while_scheduled_sending(draft.saved_draft_id.clone(), Vec::new())
            .await?;
        self.send_message_unguarded(account, draft, key).await
    }

    /// [`Self::send_message`] without the scheduled-send guard: the
    /// scheduled send itself (`engine/later.rs`), which holds the claim.
    pub(crate) async fn send_message_unguarded(
        &self,
        account: AccountId,
        draft: Draft,
        key: Option<IdempotencyKey>,
    ) -> Result<SendOutcome> {
        check_draft(&draft, &self.inner().limits)?;
        let access = self.access(account, Access::Uninterruptible).await?;
        self.inner()
            .smtp
            .check_transport(&access.account.config.smtp)?;
        // Everything from here runs in its own task: if the caller goes away, a
        // message handed to the SMTP server is neither cut off nor its outcome
        // (recorded under the idempotency key) lost.
        let (tx, rx) = oneshot::channel();
        let scope = self.clone();
        tokio::spawn(async move {
            let _ = tx.send(scope.send_detached(access, draft, key, None).await);
        });
        rx.await
            .map_err(|_| Error::Internal("the send task stopped".into()))?
    }

    /// Sends an answer to an invitation (iMIP, RFC 6047) that the engine
    /// made itself ([`crate::calendar::itip`]): the same checks, limits and
    /// path as [`Self::send_message`], with the calendar part beside the
    /// text. Never with a client's draft.
    pub(crate) async fn send_with_calendar(
        &self,
        account: AccountId,
        draft: Draft,
        calendar: CalendarPart,
    ) -> Result<SendOutcome> {
        check_draft(&draft, &self.inner().limits)?;
        let access = self.access(account, Access::Uninterruptible).await?;
        self.inner()
            .smtp
            .check_transport(&access.account.config.smtp)?;
        let (tx, rx) = oneshot::channel();
        let scope = self.clone();
        tokio::spawn(async move {
            let _ = tx.send(
                scope
                    .send_detached(access, draft, None, Some(calendar))
                    .await,
            );
        });
        rx.await
            .map_err(|_| Error::Internal("the send task stopped".into()))?
    }

    async fn send_detached(
        self,
        access: AccountAccess,
        draft: Draft,
        key: Option<IdempotencyKey>,
        calendar: Option<CalendarPart>,
    ) -> Result<SendOutcome> {
        let account_id = access.account.id;
        let claim = match &key {
            Some(key) => match self.claim_key(account_id, key).await? {
                KeyClaim::Replay(outcome) => return Ok(outcome),
                KeyClaim::New(claim) => Some(claim),
            },
            None => None,
        };
        // Recently Written To ([`crate::contacts`]): the recipients the
        // server accepts, with the names they were written with.
        let recipients: Vec<(String, Option<String>)> = draft
            .to
            .iter()
            .chain(&draft.cc)
            .chain(&draft.bcc)
            .map(|a| {
                let name = a
                    .name
                    .as_deref()
                    .map(|n| crate::contacts::vcard::clean_line(n, 256))
                    .filter(|n| !n.is_empty());
                (a.address.clone(), name)
            })
            .collect();
        let link = draft.link;
        let saved_copy = draft.saved_copy;
        let result = Box::pin(self.submit(access, draft, calendar)).await;
        if let Some(key) = &key {
            self.record_send(account_id, key, &result).await;
        }
        // A retry with the key now finds the recorded outcome.
        drop(claim);
        let (report, composed) = result?;
        let accepted: Vec<(String, Option<String>)> = recipients
            .into_iter()
            .filter(|(address, _)| {
                report
                    .accepted
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(address))
            })
            .collect();
        // Recorded in a task of its own (it waits for the store), so the
        // send answers at once, like the Sent copy below.
        if !accepted.is_empty() {
            let scope = self.clone();
            tokio::spawn(async move { scope.record_recent(account_id, accepted).await });
        }

        // The Sent copy (and the mark on the original of a reply or forward)
        // waits for the sync lock: do it in the background, so the caller learns
        // at once that the message went out. The copy's outcome is recorded and
        // handed on as soon as it is decided, while the mark goes on.
        let (tx, rx) = oneshot::channel();
        let (draft_tx, draft_rx) = match saved_copy {
            Some(_) => {
                let (t, r) = oneshot::channel::<DraftRemoval>();
                (Some(t), Some(r))
            }
            None => (None, None),
        };
        let scope = self.clone();
        tokio::spawn(async move {
            let (copy_tx, copy_rx) = oneshot::channel::<SentCopy>();
            let report = async {
                let Ok(copy) = copy_rx.await else { return };
                if let (Some(key), Some(stored)) = (key, StoredSentCopy::from_copy(&copy)) {
                    scope.record_sent_copy(account_id, key, &stored).await;
                }
                let _ = tx.send(copy);
            };
            let save = Box::pin(scope.save_to_sent(
                account_id,
                &composed,
                link,
                saved_copy,
                |copy| {
                    let _ = copy_tx.send(copy);
                },
                |removal| {
                    if let Some(t) = draft_tx {
                        let _ = t.send(removal);
                    }
                },
            ));
            tokio::join!(save, report);
        });
        Ok(SendOutcome {
            report,
            sent_copy: SentCopyHandle {
                rx,
                draft: draft_rx,
            },
            replayed: false,
        })
    }

    /// Claims `key` for a send, or returns what is known about an earlier send
    /// with it.
    async fn claim_key(&self, account: AccountId, key: &IdempotencyKey) -> Result<KeyClaim> {
        let entry = (account, key.as_str().to_owned());
        {
            let mut set = self
                .inner()
                .sends_in_flight
                .lock()
                .map_err(|_| Error::Internal("send key set poisoned".into()))?;
            if !set.insert(entry.clone()) {
                return Err(Error::Busy(
                    "a send with this idempotency key is in progress".into(),
                ));
            }
        }
        let claim = InFlight {
            inner: self.engine.inner.clone(),
            entry,
        };
        let limits = &self.inner().limits;
        let retention = i64::try_from(limits.send_key_retention.as_secs()).unwrap_or(i64::MAX);
        let max_keys = limits.max_send_keys_per_account;
        let k = key.as_str().to_owned();
        let state = self
            .db()
            .call(move |s| s.send_key_begin(account, &k, retention, max_keys))
            .await?;
        match state {
            SendKeyState::New => Ok(KeyClaim::New(claim)),
            SendKeyState::Sent {
                report_json,
                sent_copy_json,
            } => {
                let report: SendReport = serde_json::from_str(&report_json)
                    .map_err(|e| Error::Internal(format!("stored send report: {e}")))?;
                let copy = sent_copy_json
                    .and_then(|j| serde_json::from_str::<StoredSentCopy>(&j).ok())
                    .map_or(SentCopy::Unknown, StoredSentCopy::into_copy);
                Ok(KeyClaim::Replay(SendOutcome {
                    report,
                    sent_copy: SentCopyHandle::ready(copy),
                    replayed: true,
                }))
            }
            // Pending in the store but not running here: an earlier process was
            // stopped in the middle of the send.
            SendKeyState::Pending => Err(Error::SendOutcomeUnknown(
                "an earlier send with this idempotency key was interrupted".into(),
            )),
            SendKeyState::Unknown => Err(Error::SendOutcomeUnknown(
                "an earlier send with this idempotency key may or may not have gone out".into(),
            )),
        }
    }

    /// Whether a send with `key` from `account` would answer from an earlier
    /// send (its recorded report, `Busy` while it runs, or an unknown outcome)
    /// rather than send: see [`OwnerHandle::send_key_recorded`].
    pub(crate) async fn send_key_recorded(
        &self,
        account: AccountId,
        key: IdempotencyKey,
    ) -> Result<bool> {
        let access = self.access(account, Access::Shared).await?;
        let running = self
            .inner()
            .sends_in_flight
            .lock()
            .map_err(|_| Error::Internal("send key set poisoned".into()))?
            .contains(&(account, key.as_str().to_owned()));
        if running {
            return Ok(true);
        }
        let retention =
            i64::try_from(self.inner().limits.send_key_retention.as_secs()).unwrap_or(i64::MAX);
        access
            .interruptible(
                self.db()
                    .read(move |s| s.send_key_known(account, key.as_str(), retention)),
            )
            .await
    }

    /// Records a send's outcome under its key: sent (with the report), unknown, or
    /// forgotten when nothing was sent (so a retry may send).
    async fn record_send(
        &self,
        account: AccountId,
        key: &IdempotencyKey,
        result: &Result<(SendReport, Composed)>,
    ) {
        let k = key.as_str().to_owned();
        let outcome = match result {
            Ok((report, _)) => match serde_json::to_string(report) {
                Ok(json) => {
                    self.db()
                        .call(move |s| s.send_key_finish(account, &k, Some(&json)))
                        .await
                }
                Err(e) => Err(Error::Internal(format!("encoding the send report: {e}"))),
            },
            Err(Error::SendOutcomeUnknown(_)) => {
                self.db()
                    .call(move |s| s.send_key_finish(account, &k, None))
                    .await
            }
            Err(_) => {
                self.db()
                    .call(move |s| s.send_key_forget(account, &k))
                    .await
            }
        };
        if let Err(err) = outcome {
            // The key stays pending: a retry reports the outcome as unknown, never
            // sends twice.
            tracing::error!(
                owner = %self.owner,
                account = %account,
                error = %err,
                "recording a send outcome failed"
            );
        }
    }

    async fn record_sent_copy(
        &self,
        account: AccountId,
        key: IdempotencyKey,
        copy: &StoredSentCopy,
    ) {
        let json = match serde_json::to_string(copy) {
            Ok(json) => json,
            Err(e) => {
                tracing::error!(error = %e, "encoding the Sent copy outcome failed");
                return;
            }
        };
        if let Err(err) = self
            .db()
            .call(move |s| s.send_key_sent_copy(account, key.as_str(), &json))
            .await
        {
            tracing::warn!(
                owner = %self.owner,
                account = %account,
                error = %err,
                "recording the Sent copy outcome failed"
            );
        }
    }

    /// What `draft` leaves of the message size limit.
    fn room_left(&self, draft: &Draft) -> usize {
        self.inner()
            .limits
            .max_draft_size
            .saturating_sub(draft_size(draft))
    }

    /// Composes and submits the message. Consumes the account access, which keeps
    /// the account from being removed until the SMTP session ends.
    async fn submit(
        &self,
        access: AccountAccess,
        draft: Draft,
        calendar: Option<CalendarPart>,
    ) -> Result<(SendReport, Composed)> {
        let account = &access.account;
        let account_id = account.id;
        let threading = self.threading_for(account_id, draft.link).await?;
        let mut draft = draft;
        let mut kept_pictures = Vec::new();
        let from_copy = draft.saved_copy.is_some();
        if let Some(copy) = draft.saved_copy {
            // The saved draft must be this owner's, in a Drafts folder: any
            // other id reads like a missing one, and nothing is sent.
            let kept = std::mem::take(&mut draft.kept_attachments);
            let wanted = std::mem::take(&mut draft.kept_pictures);
            let room = self.room_left(&draft);
            let draft_id = draft.saved_draft_id.take();
            let (files, pictures) = self
                .sent_draft_files(copy, draft_id.as_deref(), kept, wanted, room)
                .await?;
            kept_pictures = pictures;
            let mut all = files;
            all.append(&mut draft.attachments);
            draft.attachments = all;
        }
        if from_copy || !draft.pictures.is_empty() {
            // Every picture is checked and its details removed off the async
            // threads; then the real sizes are checked again.
            let new = std::mem::take(&mut draft.pictures);
            let html = draft.html.clone();
            draft.pictures = blocking(move || {
                crate::compose::pictures::prepare_pictures(kept_pictures, new, html.as_deref())
            })
            .await?;
            check_draft(&draft, &self.inner().limits)?;
        } else {
            // No pictures: the text must not show one of WeMailIt's own either.
            crate::compose::pictures::prepare_pictures(
                Vec::new(),
                Vec::new(),
                draft.html.as_deref(),
            )?;
        }
        if !draft.forward_attachments.is_empty() {
            // `threading_for` found the original in this account; `check_draft`
            // allowed forwarded attachments only with a forward.
            let Some(DraftLink::Forward(original)) = draft.link else {
                return Err(Error::Internal(
                    "forwarded attachments without a forward".into(),
                ));
            };
            let indices = std::mem::take(&mut draft.forward_attachments);
            // What the draft leaves of the size limit, so the extraction stops
            // as soon as the files do not fit.
            let room = self.room_left(&draft);
            let forwarded = self.forwarded_attachments(original, indices, room).await?;
            draft.attachments.extend(forwarded);
            // The real sizes, now that the content is here.
            check_draft(&draft, &self.inner().limits)?;
        }
        let identity = EmailAddress {
            name: Some(account.config.display_name.clone()),
            address: account.config.email.clone(),
        };
        let env = ComposeEnv::now()?;
        let composed =
            blocking(move || compose_with(&draft, &identity, &threading, &env, calendar.as_ref()))
                .await?;
        let password = match self
            .secret_get(account_id, SecretKind::SmtpPassword)
            .await?
        {
            Some(p) => p,
            None => self
                .secret_get(account_id, SecretKind::ImapPassword)
                .await?
                .ok_or(Error::MissingSecret(account_id.0))?,
        };

        let permit = self.inner().connections.acquire(&self.owner).await?;
        let mut session = self
            .inner()
            .smtp
            .connect(&account.config.smtp)
            .await
            .map_err(Error::connect("SMTP"))?;
        session.hold(permit);
        session
            .authenticate(account.config.login_name(), &password)
            .await?;
        drop(password);
        let delivery = match session.send(&composed).await {
            Ok(d) => d,
            Err(err) => {
                session.quit().await;
                return Err(err);
            }
        };
        session.quit().await;
        drop(access);
        tracing::info!(
            owner = %self.owner,
            account = %account_id,
            accepted = delivery.accepted.len(),
            rejected = delivery.rejected.len(),
            "message sent"
        );
        let report = SendReport {
            message_id: composed.message_id.clone(),
            accepted: delivery.accepted,
            rejected: delivery.rejected,
        };
        Ok((report, composed))
    }

    /// Threading headers for a draft's reply/forward link. The linked message must
    /// be one of this owner's, in the sending account.
    async fn threading_for(
        &self,
        account: AccountId,
        link: Option<DraftLink>,
    ) -> Result<Threading> {
        let Some(link) = link else {
            return Ok(Threading::default());
        };
        let id = match link {
            DraftLink::Reply(id) | DraftLink::Forward(id) => id,
        };
        let parent = self.message(id).await?;
        if parent.account_id != account {
            return Err(message_not_found(id));
        }
        let own = parent.message_id_header.as_deref();
        Ok(match link {
            DraftLink::Reply(_) => Threading::reply(own, &parent.references),
            DraftLink::Forward(_) => Threading::forward(own),
        })
    }

    /// The attachments of `original` at `indices`, from its stored (or freshly
    /// downloaded, once) content, ready to send: each must be a forwardable
    /// attachment within the attachment size limit, and together they must fit
    /// into `room` bytes. The original is parsed once; decoding stops at the
    /// first file that does not fit ([`crate::mime::forwarded_parts`]).
    async fn forwarded_attachments(
        &self,
        original: MessageId,
        indices: Vec<u32>,
        room: usize,
    ) -> Result<Vec<OutgoingAttachment>> {
        let raw = match self.load_message(original).await {
            Ok(Loaded::Cached(raw) | Loaded::Downloaded(raw, _)) => raw,
            // Larger than the engine downloads: so are its files, together.
            Err(Error::BodyTooLarge { limit, .. }) => {
                return Err(Error::InvalidDraft {
                    field: "draft",
                    reason: format!(
                        "the original is larger than WeMailIt downloads ({limit} bytes)"
                    ),
                })
            }
            Err(e) => return Err(e),
        };
        let each = self.inner().limits.max_attachment_size;
        blocking(move || crate::mime::forwarded_parts(&raw, &indices, each, room)).await
    }

    /// Appends the sent message to the Sent folder and refreshes that folder,
    /// under the account's sync lock and the sync time limit; hands the
    /// outcome to `done` as soon as it is decided; then, still under the lock
    /// but under a time limit of its own ([`EngineLimits::flag_action_timeout`]),
    /// marks the original of a reply or forward (see [`Self::mark_original`]).
    /// A mark that stalls, fails or is cut off by the account's removal is only
    /// logged: it never changes the Sent copy's outcome.
    async fn save_to_sent(
        &self,
        account_id: AccountId,
        composed: &Composed,
        link: Option<DraftLink>,
        saved_copy: Option<MessageId>,
        done: impl FnOnce(SentCopy),
        draft_done: impl FnOnce(DraftRemoval) + Send,
    ) {
        let failed = |err: &Error| {
            tracing::warn!(
                owner = %self.owner,
                account = %account_id,
                error = %err,
                "saving to Sent failed"
            );
            SentCopy::Failed {
                error: self.client_error(err),
            }
        };
        let access = match self.access(account_id, Access::SyncWait).await {
            Ok(access) => access,
            Err(err) => {
                done(failed(&err));
                return self.keep_sent_draft(saved_copy, composed, draft_done).await;
            }
        };
        let account = &access.account;
        let saved = access
            .interruptible(self.engine.time_limited(Box::pin(async {
                let mut session = self.login(account).await?;
                let copy = self.save_copy(&mut session, account.id, composed).await;
                Ok((copy, session))
            })))
            .await;
        let (copy, mut session) = match saved {
            Ok((copy, session)) => (copy.unwrap_or_else(|err| failed(&err)), session),
            Err(err) => {
                drop(access);
                done(failed(&err));
                return self.keep_sent_draft(saved_copy, composed, draft_done).await;
            }
        };
        // The draft the message came from goes only now that the Sent copy
        // is saved; without a Sent copy it stays.
        let sent_saved = matches!(copy, SentCopy::Saved { .. });
        let retire = saved_copy.filter(|_| sent_saved);
        if link.is_none() && retire.is_none() {
            // Nothing to mark: the lock is free again before the outcome is
            // known, so a sync asked for right after it is not refused.
            session.logout().await;
            drop(access);
            done(copy);
            return self.keep_sent_draft(saved_copy, composed, draft_done).await;
        }
        done(copy);
        if let Some(draft) = retire {
            let limit = self.inner().limits.flag_action_timeout;
            let retired = access
                .interruptible(async {
                    tokio::time::timeout(
                        limit,
                        self.retire_after_send(&mut session, account.id, draft),
                    )
                    .await
                    .map_err(|_| timed_out())
                })
                .await;
            let removal = if let Ok(removal) = retired {
                removal
            } else if self.removal_marked(draft).await {
                tracing::warn!(
                    owner = %self.owner,
                    account = %account_id,
                    "retiring the sent message's draft was cut off; tried again at the next sync"
                );
                self.mark_sent_draft(draft, DraftSentState::Removing).await;
                DraftRemoval::Removing
            } else {
                // Cut off before it was marked: nothing removes it later.
                DraftRemoval::NotRemoved
            };
            draft_done(removal);
        } else {
            self.keep_sent_draft(saved_copy, composed, draft_done).await;
        }
        let Some(link) = link else {
            session.logout().await;
            return;
        };
        let limit = self.inner().limits.flag_action_timeout;
        let marked = access
            .interruptible(async {
                tokio::time::timeout(limit, async {
                    let mut session = session;
                    let marked = Box::pin(self.mark_original(&mut session, account.id, link)).await;
                    session.logout().await;
                    marked
                })
                .await
                .map_err(|_| timed_out())?
            })
            .await;
        if let Err(err) = marked {
            tracing::warn!(
                owner = %self.owner,
                account = %account_id,
                error = %err,
                "marking the original as answered or forwarded failed"
            );
        }
    }

    /// Without a Sent copy the draft a message was written in stays, as the
    /// person's copy of what was sent ("Sent · Kept Here"), and the message as
    /// it was sent is kept for Save To Sent ([`drafts`]).
    async fn keep_sent_draft(
        &self,
        saved_copy: Option<MessageId>,
        composed: &Composed,
        draft_done: impl FnOnce(DraftRemoval) + Send,
    ) {
        if let Some(copy) = saved_copy {
            self.keep_sent_message(copy, composed).await;
            self.mark_sent_draft(copy, DraftSentState::KeptHere).await;
            draft_done(DraftRemoval::KeptHere);
        }
    }

    /// [`Self::mark_original`] in a session of `account`, as if the send had
    /// gone out from `as_account`.
    #[cfg(test)]
    pub(crate) async fn mark_original_for_tests(
        &self,
        account: &Account,
        as_account: AccountId,
        link: DraftLink,
    ) -> Result<()> {
        let mut session = self.login(account).await?;
        let marked = self.mark_original(&mut session, as_account, link).await;
        session.logout().await;
        marked
    }

    /// Marks the original of a sent reply `\Answered`, or of a sent forward
    /// `$Forwarded`, on the server and then in the store, in the logged-in
    /// `session` of `account`. Only where the folder's `PERMANENTFLAGS` allow
    /// the flag (see [`Selected`](crate::imap::session::Selected)), never in a
    /// read-only folder, never in a folder whose `UIDVALIDITY` changed, and
    /// only for a message of `account` itself. Never fails the send: the
    /// caller only logs a failure. Nothing to do when the store already has the
    /// mark. Moves the change marker ([`OwnerHandle::change_marker`]), so other
    /// windows and devices show the mark.
    async fn mark_original(
        &self,
        session: &mut Session,
        account: AccountId,
        link: DraftLink,
    ) -> Result<()> {
        let (id, flag) = match link {
            DraftLink::Reply(id) => (id, StoreFlag::Answered),
            DraftLink::Forward(id) => (id, StoreFlag::Forwarded),
        };
        // The owner- and scope-checked lookup, as for the threading headers;
        // and the session is the sending account's: never a folder of the same
        // name in another account.
        let summary = self.message(id).await?;
        if summary.account_id != account {
            return Ok(());
        }
        let marked = |flags: &MessageFlags| match flag {
            StoreFlag::Answered => flags.answered,
            _ => flags.forwarded(),
        };
        if marked(&summary.flags) {
            return Ok(());
        }
        let owner = self.owner.clone();
        let Some(location) = self
            .db()
            .read(move |s| s.message_location(&owner, id))
            .await?
        else {
            return Ok(());
        };
        if location.account_id != account {
            return Ok(());
        }
        let selected = session.select(&location.folder_path).await?;
        if selected.uidvalidity.is_none() || selected.uidvalidity != location.uidvalidity {
            return Err(Error::CommandFailed {
                command: "SELECT",
                code: None,
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        let allowed = match flag {
            StoreFlag::Answered => selected.answered_flag,
            _ => selected.forwarded_keyword,
        };
        if selected.read_only || !allowed {
            // Not allowed here: skipped quietly.
            return Ok(());
        }
        let Changed { done, fetched, .. } = session
            .uid_store(&[location.uid], true, &[flag], false)
            .await?;
        check("UID STORE", &done)?;
        let reported = fetched
            .into_iter()
            .find(|f| f.uid == location.uid)
            .and_then(|f| f.flags.map(|l| (l, f.modseq)));
        // The server's flags when it sent them; otherwise, if the message is
        // still there, the stored ones as they are now with the mark (`+FLAGS`
        // keeps every other flag). A message gone meanwhile is left to the
        // next sync, which removes it.
        let (flags, modseq) = if let Some((list, modseq)) = reported {
            (
                MessageFlags::from_imap(list.iter().map(String::as_str)),
                modseq,
            )
        } else {
            if !session
                .present(&[location.uid])
                .await?
                .contains(&location.uid)
            {
                return Ok(());
            }
            let mut flags = self.message(id).await?.flags;
            if marked(&flags) {
                return Ok(());
            }
            if flag == StoreFlag::Answered {
                flags.answered = true;
            } else {
                flags.keywords.push(FORWARDED_KEYWORD.to_owned());
            }
            (flags, None)
        };
        let (folder, uid) = (location.folder_id, location.uid);
        self.db()
            .call(move |s| s.update_flags(folder, &[(uid, flags, modseq)]))
            .await?;
        self.note_change(account);
        Ok(())
    }

    async fn sent_folder(&self, account: AccountId) -> Result<Option<Folder>> {
        let owner = self.owner.clone();
        Ok(self
            .db()
            .read(move |s| s.folders(&owner, account))
            .await?
            .into_iter()
            .find(|f| f.role == Some(FolderRole::Sent) && f.selectable))
    }

    async fn save_copy(
        &self,
        session: &mut Session,
        account_id: AccountId,
        composed: &Composed,
    ) -> Result<SentCopy> {
        let mut sent = self.sent_folder(account_id).await?;
        if sent.is_none() {
            // The folder list may be stale: refresh it once.
            let remote = session.list().await?;
            check_folder_list(&remote)?;
            self.db()
                .call(move |s| s.replace_folders(account_id, &remote))
                .await?;
            sent = self.sent_folder(account_id).await?;
        }
        let Some(folder) = sent else {
            return Ok(SentCopy::NoSentFolder);
        };
        let folder_id = folder.id;
        let path = self.folder_path(folder_id).await?;
        session.append(&path, "\\Seen", &composed.sent_copy).await?;

        // The copy is on the server now. Problems updating the local store are
        // logged, not reported as a failed save: the next sync picks it up.
        let message_id = match self.refresh_sent(session, folder_id, &path, composed).await {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(
                    owner = %self.owner,
                    folder = %folder_id,
                    error = %err,
                    "syncing Sent after append failed"
                );
                None
            }
        };
        Ok(SentCopy::Saved {
            folder_id,
            message_id,
        })
    }

    /// Syncs the Sent folder and caches the sent copy's body locally.
    async fn refresh_sent(
        &self,
        session: &mut Session,
        folder: FolderId,
        path: &str,
        composed: &Composed,
    ) -> Result<Option<MessageId>> {
        session.enable_qresync().await?;
        let limits = &self.inner().limits;
        let budget = SyncBudget::new(limits.sync_budget);
        sync_folder(
            session,
            self.db(),
            folder,
            path,
            budget,
            limits.max_messages_per_account,
        )
        .await?;
        let header = composed.message_id.clone();
        let Some(id) = self
            .db()
            .read(move |s| s.message_by_header(folder, &header))
            .await?
        else {
            return Ok(None);
        };
        let owner = self.owner.clone();
        let Some(location) = self
            .db()
            .read(move |s| s.message_location(&owner, id))
            .await?
        else {
            return Ok(None);
        };
        let raw = composed.sent_copy.clone();
        let (parsed, raw) = blocking(move || {
            let parsed = parse_message(id, &raw)?;
            Ok((parsed, raw))
        })
        .await?;
        let has_attachments = parsed.has_attachments;
        let text = search::body_text(&parsed.body);
        let snippet = parsed.snippet;
        let quota = limits.body_cache_per_account;
        let stored = self
            .db()
            .call(move |s| {
                s.store_body(
                    id,
                    &location,
                    &raw,
                    has_attachments,
                    snippet.as_deref(),
                    &text,
                    quota,
                )
            })
            .await?;
        Ok(stored.then_some(id))
    }
}

// --------------------------------------------------------------- owner handle

/// The mail operations of one owner. Get one with [`Engine::for_owner`]; it is
/// cheap to make and to clone.
///
/// Every id passed in (account, folder, conversation, message, the message a
/// draft replies to) is looked up **within this owner only**: an id of another
/// owner fails with [`ErrorCode::NotFound`] exactly like one that does not exist,
/// before anything else is done.
///
/// Errors are [`MailError`]s, safe to show to the end user; the detailed error is
/// logged.
#[derive(Debug, Clone)]
pub struct OwnerHandle {
    scope: Scope,
}

impl OwnerHandle {
    /// The owner this handle acts for.
    pub fn owner(&self) -> &OwnerId {
        self.scope.owner()
    }

    /// [`OwnerHandle::search_calendar_events`] within other caps (tests).
    #[cfg(test)]
    pub(crate) async fn search_calendar_events_within(
        &self,
        search: crate::calendar::search::EventSearch,
        caps: crate::calendar::search::SearchCaps,
    ) -> Result<crate::calendar::search::SearchResults> {
        self.scope.search_events_within(search, caps).await
    }

    /// This handle restricted to the owner's accounts whose IMAP endpoint has the
    /// [`ServerEndpoint::fingerprint`](crate::config::ServerEndpoint::fingerprint)
    /// `imap`: every other account, and its folders, conversations, messages and
    /// cached bodies, behaves exactly like one that does not exist
    /// ([`ErrorCode::NotFound`]), and [`OwnerHandle::add_account`] refuses an
    /// account at another IMAP server. For a host whose sign-in was checked
    /// against one mail server (the server's Mailbox Login): that check proves
    /// control of that server's mailbox only, so it must open nothing else.
    #[must_use]
    pub fn restricted_to_imap(mut self, imap: &str) -> Self {
        self.scope.imap_only = Some(Arc::from(imap));
        self
    }

    /// This handle without the owner's accounts `hidden`: each of them, and its
    /// folders, conversations, messages and cached bodies, behaves exactly like
    /// one that does not exist ([`ErrorCode::NotFound`]), as with
    /// [`OwnerHandle::restricted_to_imap`]. Nothing is removed: a handle made
    /// without this sees them as before. For a host that lets a person unlink
    /// a mailbox while keeping its downloaded mail, hidden, for a later link.
    /// An empty list changes nothing.
    #[must_use]
    pub fn without_accounts(mut self, hidden: &[AccountId]) -> Self {
        if !hidden.is_empty() {
            self.scope.hidden = Some(Arc::from(hidden));
        }
        self
    }

    /// This handle, calling `hook` with the new account's id whenever
    /// [`OwnerHandle::add_account`] is about to store one: after its login was
    /// checked, before the account is committed (visible to anyone) and before
    /// its password is stored. When `hook` fails, nothing is stored. For a
    /// host that keeps its own record of an account and must never have the
    /// account without it, even when the process ends in between. `hook` may
    /// have been called for an account that is then not stored. PostgreSQL never
    /// uses that id again; SQLite may give it to the next account. It runs on
    /// a blocking thread and must not call the engine.
    #[must_use]
    pub fn before_account_added(
        mut self,
        hook: impl Fn(AccountId) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.scope.before_added = Some(BeforeAdded(Arc::new(hook)));
        self
    }

    /// This handle, adding up to `more` accounts beyond
    /// [`EngineLimits::max_accounts_per_owner`]. For accounts whose number
    /// somebody else decides, such as mailboxes an administrator gave the owner.
    #[must_use]
    pub fn with_more_accounts(mut self, more: u32) -> Self {
        self.scope.more_accounts = more;
        self
    }

    /// A number that changes when a sync (pressed, of a folder, or in the
    /// background) changed this handle's stored mail: new, changed or removed
    /// messages or folders, or a sync that failed part-way. Equal numbers mean
    /// nothing synced changed in between, so a window need not load its lists
    /// again. Only the accounts this handle can open count; it says nothing
    /// about changes made through the handle's own actions, and starts afresh
    /// (from a different number) when the engine does.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::accounts`].
    pub async fn change_marker(&self) -> Result<u64, MailError> {
        let accounts = self.accounts().await?;
        let ids: Vec<AccountId> = accounts.iter().map(|a| a.id).collect();
        Ok(self.scope.change_marker_of(&ids))
    }

    /// The mail store's identifier ([`Engine::store_id`]); the same for every
    /// owner of the engine.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store cannot be opened.
    pub fn store_id(&self) -> Result<String, MailError> {
        let result = self.scope.engine.store_id();
        result.map_err(|err| {
            tracing::warn!(error = %err, "reading the store identifier failed");
            self.scope.client_error(&err)
        })
    }

    /// Maps an internal error to the client-safe one and logs the detail.
    fn finish<T>(&self, op: Operation, result: Result<T>) -> Result<T, MailError> {
        result.map_err(|err| {
            let mail = self.scope.client_error(&err);
            let owner = self.scope.owner();
            match mail.code {
                ErrorCode::NotFound
                | ErrorCode::InvalidInput
                | ErrorCode::Busy
                | ErrorCode::Refused => {
                    tracing::debug!(
                        owner = %owner,
                        operation = op.name(),
                        code = mail.code.as_str(),
                        error = %err,
                        "operation refused"
                    );
                }
                _ => tracing::warn!(
                    owner = %owner,
                    operation = op.name(),
                    code = mail.code.as_str(),
                    error = %err,
                    "operation failed"
                ),
            }
            mail
        })
    }
}

/// Declares the public operations of [`OwnerHandle`] once, generating both the
/// methods (which delegate to [`Scope`] and map errors) and the [`Operation`]
/// list the cross-owner test matches on exhaustively: a new operation cannot be
/// added without the test failing to compile until it covers it.
macro_rules! owner_operations {
    ($(
        $(#[$doc:meta])*
        $variant:ident => fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;
    )*) => {
        /// Every public operation of an [`OwnerHandle`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Operation {
            $($variant,)*
        }

        impl Operation {
            /// All operations, in declaration order.
            #[cfg(test)]
            pub(crate) const ALL: &'static [Operation] = &[$(Operation::$variant,)*];

            /// The method name.
            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Operation::$variant => stringify!($name),)*
                }
            }
        }

        impl OwnerHandle {
            $(
                $(#[$doc])*
                #[allow(clippy::too_many_arguments)]
                pub async fn $name(&self, $($arg: $ty),*) -> Result<$ret, MailError> {
                    let result = self.scope.$name($($arg),*).await;
                    self.finish(Operation::$variant, result)
                }
            )*
        }
    };
}

owner_operations! {
    /// The owner's accounts.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    Accounts => fn accounts() -> Vec<Account>;

    /// Adds an account: validates the settings, checks both servers against the
    /// [`ConnectPolicy`], logs in to the IMAP server to check the credentials,
    /// stores the account and its folder list, and keeps the password in the
    /// secret store. No mail is downloaded; call [`OwnerHandle::sync_account`]
    /// next. The IMAP login is [`AccountConfig::login_name`].
    ///
    /// Limited per owner by [`EngineLimits::max_accounts_per_owner`] and the
    /// credential-check rate ([`EngineLimits::account_checks_per_owner`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for invalid settings or an unencrypted
    /// transport, [`ErrorCode::Busy`] at a limit, [`ErrorCode::ConnectionFailed`],
    /// [`ErrorCode::AuthenticationFailed`], [`ErrorCode::ServerRejected`] (also
    /// for a folder list without INBOX), [`ErrorCode::Timeout`].
    AddAccount => fn add_account(config: AccountConfig, password: Secret) -> Account;

    /// Looks up the IMAP and SMTP settings the domain of `email` publishes
    /// ([`crate::autoconfig`]): `https://autoconfig.<domain>/…` (Mailcow's,
    /// with the address in its query), then the domain's
    /// `/.well-known/autoconfig/…`; no SRV records, no autodiscover, no
    /// guessed host names, no third party. Only TLS and STARTTLS on the
    /// usual ports with a password sign-in are accepted. **No password is
    /// sent and nothing is stored**: the answer is a suggestion with its
    /// source, for the person to confirm before the servers are checked as
    /// for settings typed in. Fetched like a subscribed calendar (`https`,
    /// port 443, no private or local address, also after redirects).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] when `email` is not an address with a
    /// domain name; [`ErrorCode::Busy`] while this person has a lookup
    /// running, after 10 lookups in 10 minutes, or when the engine's fetches
    /// are all taken (nothing is fetched then).
    LookupMailSettings => fn lookup_mail_settings(email: String) -> crate::autoconfig::MailSettingsLookup;

    /// Removes an account, its passwords and its locally stored mail. Nothing is
    /// deleted on the server. Operations of the account that are in progress or
    /// queued end with [`ErrorCode::NotFound`] (a send that is already talking to
    /// the SMTP server is waited for). The secrets are deleted before the data.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::Internal`] if
    /// the store or secret store fails.
    RemoveAccount => fn remove_account(account: AccountId) -> ();

    /// Replaces the stored IMAP password of an account. Does not contact the
    /// server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::InvalidInput`] for an empty password, [`ErrorCode::Internal`]
    /// if the secret store fails.
    SetPassword => fn set_password(account: AccountId, password: Secret) -> ();

    /// Sets a separate SMTP password, or with `None` removes it so the IMAP
    /// password is used for sending too (the usual case, e.g. on Mailcow). Does not
    /// contact the server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::InvalidInput`] for an empty password, [`ErrorCode::Internal`]
    /// if the secret store fails.
    SetSmtpPassword => fn set_smtp_password(account: AccountId, password: Option<Secret>) -> ();

    /// Removes one saved password of an account (the IMAP or the separate SMTP
    /// password), leaving the other and the account as they are. Does not contact
    /// the server. The secret store checks its delete, and the engine reads the
    /// key back: the call fails unless the password is gone. Removing a password
    /// that is not saved is not an error.
    ///
    /// For a host that stops using a password the mail server clearly refused,
    /// so it is not tried again and again (which could lock the mailbox). Until
    /// a new IMAP password is set, syncs fail with
    /// [`ErrorCode::AuthenticationFailed`] without contacting the server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::Internal`] if
    /// the secret store fails or the password is still there.
    RemovePassword => fn remove_password(account: AccountId, kind: SecretKind) -> ();

    /// Changes an account's IMAP and SMTP servers (host, port, security), checked
    /// like [`OwnerHandle::add_account`]: the settings are validated, both
    /// transports must be encrypted, the credential-check rate applies, then the
    /// engine signs in to the new IMAP server with the **saved** password and
    /// reads its folder list, and signs in to the new SMTP server with the saved
    /// sending password (nothing is sent). Each check is given up after `limit`.
    ///
    /// Only when both checks work is anything changed, and then without a sync
    /// of the account running: a running sync is waited for at most `limit`
    /// too, then the call fails as busy without changing anything. When the IMAP host name changes (ignoring case),
    /// the mail stored for the account is removed and the new server's folder
    /// list stored; the next sync downloads the mail again. The calendars and
    /// address books stored for it ([`crate::dav`]) are removed too, and a
    /// running calendar and contacts discovery or sync of the account is
    /// ended (it fails as busy) and waited for, at most `limit`, before the
    /// change is saved. A changed port or security, or a changed SMTP server,
    /// keeps the stored mail. Nothing is changed on any mail server.
    ///
    /// # Errors
    ///
    /// [`ServerUpdate::CheckFailed`] (not an error) when a check failed;
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::InvalidInput`]
    /// for invalid settings or an unencrypted transport, [`ErrorCode::Busy`] at
    /// the credential-check rate or while a sync (or, for a new host, a
    /// calendar and contacts operation) of the account still runs `limit`
    /// after the checks, [`ErrorCode::Internal`] if the store fails.
    UpdateServers => fn update_servers(account: AccountId, imap: ServerEndpoint, smtp: ServerEndpoint, limit: Duration) -> ServerUpdate;

    /// Records what the host found on the last sync or check of an account, with
    /// the time, in the store: it survives a restart, and goes with the account
    /// when the account is removed.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::Internal`] if
    /// the store fails.
    RecordSyncOutcome => fn record_sync_outcome(account: AccountId, outcome: SyncOutcome) -> ();

    /// The outcome last recorded with [`OwnerHandle::record_sync_outcome`], if
    /// any.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::Internal`] if
    /// the store fails.
    SyncOutcomeOf => fn sync_outcome(account: AccountId) -> Option<RecordedSyncOutcome>;

    /// Folders of an account as stored locally (refreshed by
    /// [`OwnerHandle::sync_account`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, [`ErrorCode::Internal`] if
    /// the store fails.
    ListFolders => fn list_folders(account: AccountId) -> Vec<Folder>;

    /// Refreshes the folder list and synchronises every selectable folder over one
    /// connection. A failing folder does not stop the others; it is reported in
    /// [`AccountSyncReport::failed`]. When the time budget
    /// ([`EngineLimits::sync_budget`]) runs out, the remaining folders are listed in
    /// [`AccountSyncReport::deferred`] and the next sync continues. Stops storing
    /// new messages at [`EngineLimits::max_messages_per_account`].
    ///
    /// Only one sync per account runs at a time.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Busy`] if a sync of the account (or a Sent-folder save) is
    /// already running or the connection limits are reached, connection,
    /// authentication and server errors (also a folder list without INBOX, which
    /// leaves the local folders untouched), [`ErrorCode::Timeout`] after
    /// [`EngineLimits::sync_timeout`], [`ErrorCode::NotFound`] for an unknown
    /// account or one removed meanwhile.
    SyncAccount => fn sync_account(account: AccountId) -> AccountSyncReport;

    /// [`OwnerHandle::sync_account`] for background sync ([`crate::background`]):
    /// the same work under the same locks and limits (one sync per account, the
    /// connection limits, [`EngineLimits::sync_timeout`]), except that it gives
    /// way: as soon as a mail action or a Sent-folder save of the account waits
    /// for the sync lock, this sync stops (what it synced is kept, as at a time
    /// limit) and fails as [`ErrorCode::Busy`], so background work never holds
    /// up a person's own changes.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::sync_account`]; [`ErrorCode::Busy`] also when it gave
    /// way.
    SyncAccountInBackground => fn sync_account_in_background(account: AccountId) -> AccountSyncReport;

    /// Watches the account's Inbox with IMAP IDLE (RFC 2177) until `control`
    /// says stop, calling its change report for every change the server
    /// announces (new mail, expunges, flag changes), with when the engine
    /// itself last changed the account's mail on the server; see
    /// [`crate::watch`]. It syncs nothing itself: the background loop makes
    /// the account's background sync due. One connection of its own (counted
    /// against [`EngineLimits::max_watchers`] and
    /// [`EngineLimits::max_watchers_per_owner`], never waited for) that signs
    /// in, opens the Inbox read-only (`EXAMINE`; one change is reported when
    /// it differs from what the store knows) and sends nothing but `IDLE`,
    /// `DONE` and `LOGOUT` after that; the IDLE is renewed every
    /// [`crate::watch::IDLE_REARM`] and after [`crate::watch::IDLE_SILENCE`]
    /// without a line. Without connecting at all it returns
    /// [`crate::watch::WatchEnd::Stopped`] when stopped already and
    /// [`crate::watch::WatchEnd::NotOffered`] unless the account's last sync
    /// found the `IDLE` capability. Ends with `DONE` and `LOGOUT` when asked
    /// to stop ([`crate::watch::WatchEnd::Stopped`]) and when the account's
    /// IMAP password or servers change
    /// ([`crate::watch::WatchEnd::Restart`]);
    /// [`crate::watch::WatchEnd::AwaitSync`] when it failed after sending the
    /// password and before it reached IDLE.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, also when it is
    /// removed meanwhile (its connection is dropped at once, and its removal
    /// waits for that); [`ErrorCode::Busy`] when no watcher connection is
    /// free; [`ErrorCode::AuthenticationFailed`] when the password is missing
    /// or refused (never retried here); connection, time-out and server
    /// errors otherwise (before the password was sent, or once it idled),
    /// also when the server says `BYE` or keeps ending the IDLE at once.
    WatchInbox => fn watch_inbox(account: AccountId, control: crate::watch::WatchControl) -> crate::watch::WatchEnd;

    /// Synchronises one folder.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::sync_account`]; [`ErrorCode::NotFound`] for an unknown
    /// folder.
    SyncFolder => fn sync_folder(folder: FolderId) -> FolderSyncReport;

    /// One page of conversations with at least one message in `folder`, newest
    /// first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown folder, [`ErrorCode::Internal`] if
    /// the store fails.
    ListConversations => fn list_conversations(folder: FolderId, paging: Paging) -> ConversationPage;

    /// Searches the owner's stored mail (nothing is asked of the mail server):
    /// conversations with a message whose subject, sender or recipient names and
    /// addresses, preview text or cached body text contain every word of
    /// [`SearchQuery::text`] (see there), newest matching message first.
    ///
    /// Searches every account of the owner, or [`SearchQuery::account`]; every
    /// folder except Junk and Trash, or only [`SearchQuery::folder`] (which may
    /// be Junk or Trash). Results are conversations as a folder listing shows
    /// them, at most [`EngineLimits::max_search_results`] per page. Text without
    /// any word that can match finds nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account or folder (or a folder of
    /// another account than the one given), [`ErrorCode::InvalidInput`] for text
    /// longer than [`EngineLimits::max_search_chars`] or with more than
    /// [`EngineLimits::max_search_words`] words, [`ErrorCode::Timeout`] when the
    /// search takes longer than [`EngineLimits::search_timeout`],
    /// [`ErrorCode::Internal`] if the store fails.
    Search => fn search(query: SearchQuery) -> SearchPage;

    /// Searches one account's folder, or its folders except Junk and Trash
    /// (unless asked), **on the mail server** with IMAP `UID SEARCH`, for mail
    /// that is not downloaded too (`engine/server_search.rs` describes every
    /// step and bound). The hits, newest received first, at most
    /// [`ServerSearch::limit`] (default 50, at most 100), name downloaded
    /// messages by their local ids; the others are listed from what the
    /// server sends and **not stored**. Read-only on the server (`EXAMINE`,
    /// `BODY.PEEK`). One per person at a time; per folder 20 s, in all 60 s,
    /// at most 25 folders: what was not searched is said per folder
    /// ([`ServerSearchResults::folders`], [`ServerSearchResults::complete`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] (field `search.text`, `search.since`,
    /// `search.before` or `folder`) before anything is contacted;
    /// [`ErrorCode::NotFound`] for an unknown account or a folder of another
    /// account; [`ErrorCode::Busy`] while this person has a server search
    /// running, or at the connection limits; when no folder could be
    /// searched: [`ErrorCode::Timeout`], [`ErrorCode::Refused`] (the server
    /// refused, or cannot search this text), and the connection and sign-in
    /// errors of a sync.
    SearchServer => fn search_server(query: ServerSearch) -> ServerSearchResults;

    /// Opens a hit of [`OwnerHandle::search_server`] that is not downloaded
    /// (search.html D22, "opens after a short fetch"): message `uid` of the
    /// owner's `folder`, while the folder's `UIDVALIDITY` on the server is
    /// still `uidvalidity` (and the stored one), is fetched as a sync fetches
    /// a new message and stored, so it opens like any other. One that is
    /// stored already is only looked up. Read-only on the server
    /// (`EXAMINE`, `BODY.PEEK`); within the account's message limit.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a folder that is not the owner's;
    /// [`ErrorCode::Refused`] when the folder changed (its `UIDVALIDITY`),
    /// was not synced yet, the message is gone, or the account is full;
    /// [`ErrorCode::Busy`] at the connection limits; the connection and
    /// sign-in errors of a sync.
    OpenServerHit => fn open_server_hit(folder: FolderId, uidvalidity: u32, uid: u32) -> crate::model::ServerHitOpened;

    /// A conversation with all its messages (across folders), oldest first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown conversation,
    /// [`ErrorCode::Internal`] if the store fails.
    Conversation => fn conversation(id: ConversationId) -> Conversation;

    /// Metadata of one message.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown message, [`ErrorCode::Internal`] if
    /// the store fails.
    Message => fn message(id: MessageId) -> MessageSummary;

    /// The decoded body and attachment list of a message. Downloaded from the server
    /// on first use (without setting `\Seen`) and cached in the store, within the
    /// account's cache quota ([`EngineLimits::body_cache_per_account`]).
    ///
    /// Downloads are limited per account and engine-wide
    /// ([`EngineLimits::max_body_fetches_per_account`],
    /// [`EngineLimits::max_body_fetches`]); further calls wait.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] if the message is unknown, no longer on the server,
    /// or was removed or replaced locally while it downloaded (also when its
    /// account is removed), [`ErrorCode::TooLarge`] above
    /// [`EngineLimits::max_body_size`], connection and server errors.
    FetchBody => fn fetch_body(id: MessageId) -> MessageBody;

    /// The decoded content of attachment `index` ([`Attachment::index`]) of a
    /// message. Takes the complete message from the body cache, or downloads and
    /// caches it exactly like [`OwnerHandle::fetch_body`] (without setting `\Seen`,
    /// within the same download limits); nothing else is cached. The content is
    /// held in memory, at most [`EngineLimits::max_attachment_download_size`] bytes.
    ///
    /// The file name and content type are the sender's: untrusted.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as for [`OwnerHandle::fetch_body`], and for an
    /// index the message has no attachment at; [`ErrorCode::TooLarge`] above
    /// [`EngineLimits::max_attachment_download_size`] (or a message above
    /// [`EngineLimits::max_body_size`]); connection and server errors.
    ///
    /// [`Attachment::index`]: crate::Attachment::index
    FetchAttachment => fn fetch_attachment(id: MessageId, index: u32) -> AttachmentContent;

    /// Save All on the web: a ZIP that stores the listed attachments of
    /// message `id` ([`crate::save_all`]: no compression, safe unique names),
    /// at most [`crate::save_all::MAX_ARCHIVE_FILES`] files and
    /// [`EngineLimits::max_attachment_download_size`] (and
    /// [`crate::pictures::MAX_ARCHIVE_BYTES`]) together. An attachment whose
    /// bytes do not fit is left out and named. Takes the message like
    /// [`OwnerHandle::fetch_attachment`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as [`OwnerHandle::fetch_attachment`] and for a
    /// message without listed attachments; [`ErrorCode::TooLarge`] past the
    /// limits (checked on the listed sizes before anything is decoded).
    AttachmentsArchive => fn attachments_archive(id: MessageId) -> crate::save_all::AttachmentsArchive;

    /// The message's HTML part, sanitised for display (see `html.rs` and
    /// `docs/development.md`, "HTML Mail"): only inert formatting, links to
    /// `http`, `https` and `mailto` only, inline (`cid:`) and `data:` images
    /// embedded as `data:` URLs when they are PNG, JPEG, GIF or WebP, remote
    /// images removed and counted, inline styles reduced to an allow-list. Takes
    /// the complete message like [`OwnerHandle::fetch_attachment`] (from the body
    /// cache, or downloaded and cached, without setting `\Seen`).
    ///
    /// [`HtmlOutcome::NoHtml`] when the message has no HTML part;
    /// [`HtmlOutcome::NotShown`] when it is over a limit
    /// ([`EngineLimits::max_html_size`], [`EngineLimits::max_html_elements`],
    /// [`EngineLimits::max_html_depth`], [`EngineLimits::html_time_budget`]) or
    /// the result is not stable: show the plain text then, never the raw HTML.
    ///
    /// The outcome is remembered for a while (keyed by owner, message and the
    /// body's content; see `html_cache.rs`), so opening the message again, or
    /// [`OwnerHandle::html_status`] for it, does not sanitise again.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::fetch_body`]; [`ErrorCode::Busy`] when the owner has
    /// [`EngineLimits::max_html_renders_per_owner`] sanitisations running or
    /// has used up [`EngineLimits::html_render_burst`], or when all
    /// [`EngineLimits::max_html_renders`] stay taken for a second.
    RenderHtml => fn render_html(id: MessageId) -> MessageHtml;

    /// What [`OwnerHandle::render_html`] would show, without the HTML: whether
    /// the message has HTML, whether it can be shown (and how many images were
    /// removed) or why not. Shares the remembered outcomes with
    /// [`OwnerHandle::render_html`], so asking for the status and then the
    /// HTML sanitises once.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::render_html`].
    HtmlStatus => fn html_status(id: MessageId) -> HtmlStatus;

    /// Load Images, for message `id` only: fetches the pictures of its remote
    /// images (only the addresses the sanitiser listed from the stored
    /// message, at most [`crate::remote_images::MAX_PICTURES`], under the
    /// rules of [`crate::remote_images`]) and prepares the message again with
    /// them, embedded like inline pictures. The result is kept for
    /// [`crate::remote_images::KEEP_FOR`] for this owner and message only
    /// ([`OwnerHandle::render_html_with_images`] shows it); a second call
    /// fetches only the pictures that failed (Try Again). Nothing is
    /// remembered beyond that: the message opens blocked again later.
    ///
    /// A message without remote images (or whose HTML is not shown) gives an
    /// empty report and fetches nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as [`OwnerHandle::message`];
    /// [`ErrorCode::Refused`] for a message in the Junk folder (images are
    /// never loaded there); [`ErrorCode::Busy`] while another load of the
    /// owner runs, when the engine's load slots stay taken, or as
    /// [`OwnerHandle::render_html`]. Picture failures are never errors: the
    /// report says which failed and why.
    LoadRemoteImages => fn load_remote_images(id: MessageId) -> crate::remote_images::RemoteImagesReport;

    /// [`OwnerHandle::render_html`] with the pictures of the owner's last
    /// [`OwnerHandle::load_remote_images`] of message `id`, while it is kept
    /// (and never for a message in Junk); otherwise exactly
    /// [`OwnerHandle::render_html`] (remote images blocked). Fetches nothing.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::render_html`].
    RenderHtmlWithImages => fn render_html_with_images(id: MessageId) -> MessageHtml;

    /// The message's frame as asked for ([`crate::pictures::FrameOptions`]):
    /// [`OwnerHandle::render_html`] (or, `with_images`,
    /// [`OwnerHandle::render_html_with_images`]), with the pictures sent
    /// inside a message in Junk held back unless `inside` (Show Pictures
    /// Sent Inside), and with `large` (Show Large Pictures) prepared again
    /// with pictures up to [`crate::pictures::LARGE_PICTURE_BYTES`] each and
    /// [`crate::pictures::LARGE_PICTURES_TOTAL`] together. Fetches nothing.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::render_html`].
    RenderFrameHtml => fn render_frame_html(id: MessageId, options: crate::pictures::FrameOptions) -> MessageHtml;

    /// The pictures sent inside message `id` ([`crate::pictures`]): each
    /// with its type from its bytes, size, dimensions, description and
    /// whether it is shown; whether the message is in Junk; and whether
    /// Always Load From This Sender is offered (a sender the person's own
    /// receiving server verified, never in Junk) or already chosen.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::fetch_body`] (nothing is sanitised).
    MessagePictures => fn message_pictures(id: MessageId) -> crate::pictures::PictureList;

    /// The bytes of picture `index` (an [`crate::Attachment::index`] that
    /// [`OwnerHandle::message_pictures`] lists) as it came, with its type
    /// from its bytes (PNG, JPEG, GIF or WebP; `None` otherwise).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as [`OwnerHandle::fetch_body`] and for an
    /// index that is not a listed picture; [`ErrorCode::TooLarge`] above
    /// [`EngineLimits::max_attachment_download_size`].
    FetchPicture => fn fetch_picture(id: MessageId, index: u32) -> crate::pictures::PictureContent;

    /// Save All on the web: a ZIP that stores every listed picture of
    /// message `id` (no compression), with safe, unique names.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as [`OwnerHandle::fetch_body`] and for a
    /// message without pictures; [`ErrorCode::TooLarge`] past
    /// [`crate::pictures::MAX_ARCHIVE_BYTES`].
    PicturesArchive => fn pictures_archive(id: MessageId) -> crate::pictures::PicturesArchive;

    /// Save All in the desktop app: every listed picture of message `id`, in
    /// message order, with unique safe file names (the ZIP's entry names),
    /// at most [`crate::pictures::MAX_ARCHIVE_BYTES`] together.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::pictures_archive`].
    PictureFiles => fn picture_files(id: MessageId) -> Vec<crate::pictures::PictureContent>;

    /// Always Load From This Sender: adds the verified sender of message
    /// `id` (the address is taken from the message, never from the caller)
    /// to the senders whose remote images load by themselves, for the
    /// message's account and its current mail host.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] as [`OwnerHandle::message`];
    /// [`ErrorCode::Refused`] in Junk or when the sender is not verified.
    AllowSenderImages => fn allow_sender_images(id: MessageId) -> crate::pictures::TrustedSender;

    /// The senders whose remote images always load, of the accounts this
    /// scope sees, newest first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TrustedSenders => fn trusted_senders() -> Vec<crate::pictures::TrustedSender>;

    /// Stops loading images by themselves from sender `sender`
    /// ([`crate::pictures::TrustedSender::id`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a sender that is not one of this scope's.
    RemoveTrustedSender => fn remove_trusted_sender(sender: i64) -> ();

    /// The filter rules of account `account`, read from its mail server's
    /// filter service (ManageSieve on the IMAP host, port 4190, STARTTLS) with
    /// the account's saved user name and password ([`crate::filters`]). A
    /// server without the service, and one that refuses the sign-in for
    /// filters, are states of the result, not errors. A script made elsewhere
    /// comes back read-only.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing account;
    /// [`ErrorCode::AuthenticationFailed`] when no password is saved;
    /// [`ErrorCode::Busy`] at the connection limits; ManageSieve's own
    /// connection, time-out and server errors (worded for the filter
    /// service, never with the server's text).
    ReadFilters => fn filters(account: AccountId) -> crate::filters::Filters;

    /// Saves the filter rules of account `account` (read, compare, write: see
    /// [`crate::filters`]). Nothing is saved when the active script is not
    /// the version read, was made elsewhere, or the server refuses; the
    /// [`crate::filters::SaveOutcome`] says which. Never deletes a script.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::filters`]; [`ErrorCode::InvalidInput`] for a version
    /// WeMailIt never gave; [`ErrorCode::TooLarge`] for more than
    /// [`crate::sieve::MAX_RULES`] rules (no field) or rules whose script
    /// would be too large (field [`crate::sieve::SCRIPT_FIELD`]);
    /// [`ErrorCode::Busy`] while another save of the account runs, or at the
    /// connection limits. An error once the new script was stored (a failed
    /// `SETACTIVE`, a lost connection, the time limit) may leave the save
    /// half done: load the filters again.
    SaveFilters => fn save_filters(account: AccountId, request: crate::filters::FiltersSave) -> crate::filters::SaveOutcome;

    /// The vacation reply of account `account`, read from WeMailIt's filter
    /// script on its mail server ([`crate::vacation`]), over the same
    /// connection as [`OwnerHandle::filters`]. A vacation reply in a script
    /// made elsewhere comes back read-only.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::filters`].
    ReadVacation => fn vacation(account: AccountId) -> crate::vacation::VacationInfo;

    /// Saves the vacation reply of account `account` (on or off; off keeps
    /// the text) into WeMailIt's filter script, keeping its rules (read,
    /// compare, write as [`OwnerHandle::save_filters`]). Invalid fields are
    /// an outcome, found before connecting. Never deletes a script.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::save_filters`]; [`ErrorCode::InvalidInput`] for a
    /// version WeMailIt never gave.
    SaveVacation => fn save_vacation(account: AccountId, request: crate::vacation::VacationSave) -> crate::vacation::VacationSaveOutcome;

    /// Apply To Mail Already Here: checks `rule`'s conditions on the messages
    /// stored for the account's Inbox (at most
    /// [`crate::filter_apply::SCAN_LIMIT`], the newest) and, with
    /// [`crate::filter_apply::ApplyMode::Apply`], carries out its Mark Read,
    /// Flag, Move To Folder and Delete (Move To Trash) with
    /// [`OwnerHandle::set_flags`] and [`OwnerHandle::move_messages`], on at most
    /// [`EngineLimits::max_action_messages`] of them. Forward To and Copy To
    /// Folder are never applied to mail already here, nothing is deleted
    /// permanently, and nothing is asked of the filter service. A rule with A
    /// Header, one that only forwards or copies, and one that moves to a folder
    /// the account lacks are outcomes, with nothing changed
    /// ([`crate::filter_apply`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing account;
    /// [`ErrorCode::InvalidInput`] for a rule that is not valid
    /// ([`crate::sieve::validate_rules`]) or an account without an Inbox; as
    /// [`OwnerHandle::set_flags`] and [`OwnerHandle::move_messages`] once
    /// applying.
    ApplyFilterRule => fn apply_filter_rule(account: AccountId, rule: crate::sieve::Rule, mode: crate::filter_apply::ApplyMode) -> crate::filter_apply::RuleApplication;

    /// Sets where the account's filter service is (Server Settings, "Filters
    /// (ManageSieve)"): `None`, or the IMAP host on 4190, for the default.
    /// The saved mail password is sent there when the filters are read or
    /// saved, so a custom host or port is checked against the connect policy
    /// like a mail server the person enters (on a server engine, only what
    /// the administrator allows; the port before anything is stored, every
    /// address on each connection). Contacts no server and changes no mail.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account; [`ErrorCode::InvalidInput`]
    /// for an invalid host or port (fields `filters.host`, `filters.port`);
    /// a policy refusal; [`ErrorCode::Internal`] if the store fails.
    SetFilterServer => fn set_filter_server(account: AccountId, server: Option<crate::config::FilterServer>) -> Account;

    /// Finds the calendars or address books of account `account` on its own
    /// mail host (HTTPS, port 443; the well-known address, then SOGo's DAV
    /// root) with the saved mail user name and password, and stores them
    /// ([`crate::dav`]). Known collections keep their shown/hidden choice
    /// and stored items; ones the server no longer lists are dropped. None
    /// found, a refused sign-in and an unreachable service are outcomes, not
    /// errors, and leave what was stored; a refused sign-in never marks the
    /// account as needing its password. Reads only; changes nothing on the
    /// server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing account;
    /// [`ErrorCode::AuthenticationFailed`] when no password is saved;
    /// [`ErrorCode::Busy`] while another discovery or sync of the account
    /// runs, or at the connection limits; the service's own time-out and
    /// server errors (worded for the calendar and contacts service, never
    /// with the server's text).
    DiscoverDav => fn discover_dav(account: AccountId, kind: crate::dav::DavKind) -> crate::dav::DavDiscovery;

    /// The stored calendars or address books of account `account`, as the
    /// last discovery found them. Contacts no server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing account;
    /// [`ErrorCode::Internal`] if the store fails.
    DavCollections => fn dav_collections(account: AccountId, kind: crate::dav::DavKind) -> Vec<crate::dav::DavCollection>;

    /// Shows or hides a stored calendar or address book in WeMailIt. Never
    /// sent to the server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing collection;
    /// [`ErrorCode::Internal`] if the store fails.
    SetDavCollectionShown => fn set_dav_collection_shown(collection: DavCollectionId, shown: bool) -> crate::dav::DavCollection;

    /// Brings the stored copy of a calendar or address book up to date from
    /// the account's mail host (`sync-collection`, or the ctag and `ETags`;
    /// changed items fetched in batches). Items are kept exactly as the
    /// server sent them. Reads only; changes nothing on the server. A
    /// refused sign-in and an unreachable service are outcomes, not errors.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::discover_dav`]; [`ErrorCode::NotFound`] also for a
    /// collection of an account that now points at another mail host.
    SyncDavCollection => fn sync_dav_collection(collection: DavCollectionId) -> crate::dav::DavSync;

    /// A page of the stored items of a calendar or address book (at most
    /// 100, and fewer once the page holds 16 MiB: ask on from `offset` plus
    /// the number returned until a page comes back empty). Contacts no
    /// server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing collection;
    /// [`ErrorCode::Internal`] if the store fails.
    DavItems => fn dav_items(collection: DavCollectionId, paging: Paging) -> Vec<crate::dav::DavItem>;

    /// The address books of every account the handle sees (on each
    /// account's current mail host), with each account's contacts sync and
    /// how many contacts are stored ([`crate::contacts`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    AddressBooks => fn address_books() -> Vec<crate::contacts::AccountBooks>;

    /// Starts a contacts sync of `account` (finding its address books on
    /// its mail host, then syncing each; read-only), or joins the one
    /// running, and waits for it at most `wait`. The sync goes on in a task
    /// of its own; [`OwnerHandle::contacts_sync`] tells how it stands.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails. How the sync ended is in
    /// the state, not an error.
    SyncContacts => fn sync_contacts(account: AccountId, wait: Duration) -> crate::contacts::ContactsSync;

    /// The contacts sync of `account`: running, ended (how), or none since
    /// the engine started, and the contacts stored.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails.
    ContactsSyncOf => fn contacts_sync(account: AccountId) -> crate::contacts::ContactsSync;

    /// A page of contacts (people, lists or both) of every account the
    /// handle sees, of one account, or of one address book, matching the
    /// search words, in the order asked for. Nothing is asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account or address book,
    /// [`ErrorCode::InvalidInput`] for text over
    /// [`crate::contacts::MAX_QUERY_CHARS`] characters or
    /// [`crate::contacts::MAX_QUERY_WORDS`] words, or a page size outside 1
    /// to [`crate::contacts::MAX_CONTACTS_PAGE`], [`ErrorCode::Internal`] if
    /// the store fails.
    Contacts => fn contacts(query: crate::contacts::ContactQuery) -> crate::contacts::ContactPage;

    /// One contact with its card read (photo checked), or why the card
    /// cannot be read; a list with its members looked up in its own
    /// address book.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact,
    /// [`ErrorCode::Internal`] if the store fails.
    Contact => fn contact(contact: DavItemId) -> crate::contacts::ContactCard;

    /// Contacts and lists as recipients of a new message: each person's
    /// first address, every member of each list (looked up in the list's
    /// own address book), each address once, at most
    /// [`crate::contacts::MAX_RECIPIENTS`]. Nothing is asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for no ids or more than
    /// [`crate::contacts::MAX_RECIPIENT_IDS`], [`ErrorCode::NotFound`] when
    /// any id is not a contact of the handle's (nothing is answered then),
    /// [`ErrorCode::Internal`] if the store fails.
    ContactRecipients => fn contact_recipients(contacts: Vec<DavItemId>) -> crate::contacts::Recipients;

    /// Address completion: contacts, lists and Recently Written To whose
    /// words start with the words typed, at most `limit` of each.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for text over the search limits,
    /// [`ErrorCode::Internal`] if the store fails.
    CompleteAddresses => fn complete_addresses(text: String, limit: u32) -> crate::contacts::Completion;

    /// What the contacts say about each sender: the contact saved with the
    /// address, or a contact whose name the sender gives from another
    /// address.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for more than
    /// [`crate::contacts::MAX_SENDERS`] senders or over-long ones,
    /// [`ErrorCode::Internal`] if the store fails.
    CheckSenders => fn check_senders(senders: Vec<crate::contacts::SenderQuery>) -> Vec<crate::contacts::SenderMatch>;

    /// Forgets one address (or, with `None`, every address) from Recently
    /// Written To of the accounts the handle sees. Contacts are not changed.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for an empty or over-long address,
    /// [`ErrorCode::Internal`] if the store fails.
    ForgetRecent => fn forget_recent(address: Option<String>) -> u32;

    /// Checks that `book` is an address book of the owner that the handle
    /// sees (before the body of a change to it is read). Nothing is asked
    /// of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign address book.
    CheckAddressBook => fn check_address_book(book: DavCollectionId) -> ();

    /// Checks that `contact` is a contact of the owner that the handle sees
    /// (before the body of a change to it is read). Nothing is asked of a
    /// server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign contact.
    CheckContact => fn check_contact(contact: DavItemId) -> ();

    /// Saves a new contact (vCard 3.0) in address book `book` on its mail
    /// server (`If-None-Match: *`), then fetches and stores it. Field
    /// problems are an outcome ([`crate::contacts::ContactWrite::Invalid`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown address book,
    /// [`ErrorCode::Refused`] for a read-only one, [`ErrorCode::Busy`] while
    /// a sync of the account runs, the DAV service's errors.
    CreateContact => fn create_contact(book: DavCollectionId, fields: crate::contacts::edit::ContactFields) -> crate::contacts::ContactWrite;

    /// Saves the change from `base` to `fields` onto version `revision` of
    /// `contact`, line by line (`If-Match`): everything not edited stays as
    /// written. A newer version on the server is an outcome
    /// ([`crate::contacts::ContactWrite::Changed`]); nothing is written then.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact,
    /// [`ErrorCode::Refused`] for one in a read-only book or a card WeMailIt
    /// does not change, [`ErrorCode::Busy`] while a sync runs, the DAV
    /// service's errors.
    UpdateContact => fn update_contact(contact: DavItemId, revision: String, base: crate::contacts::edit::ContactFields, fields: crate::contacts::edit::ContactFields) -> crate::contacts::ContactWrite;

    /// Deletes contacts (1 to [`crate::contacts::MAX_DELETE`]) on their mail
    /// servers, each only if it is still the version stored (`If-Match`),
    /// keeping a copy of each under Recently Deleted for 30 days.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for no or too many contacts,
    /// [`ErrorCode::NotFound`] when any is unknown (nothing is deleted),
    /// [`ErrorCode::Refused`] when any is in a read-only book (nothing is
    /// deleted), [`ErrorCode::Busy`] while a sync runs.
    DeleteContacts => fn delete_contacts(contacts: Vec<DavItemId>) -> Vec<crate::contacts::DeleteResult>;

    /// Saves a copy of `contact` (any book, read-only ones too) in address
    /// book `book` with a new `UID`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact or book,
    /// [`ErrorCode::Refused`] for a read-only book or an unreadable card.
    CopyContact => fn copy_contact(contact: DavItemId, book: DavCollectionId) -> crate::contacts::ContactWrite;

    /// Recently Deleted: the copies of contacts deleted in the last 30 days
    /// in the accounts the handle sees, newest first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    DeletedContacts => fn deleted_contacts() -> Vec<crate::contacts::DeletedContact>;

    /// Puts deleted contacts back (1 to [`crate::contacts::MAX_DELETE`]) at
    /// their address in their address book (`If-None-Match: *`).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for no or too many, [`ErrorCode::NotFound`]
    /// when any copy is unknown (nothing is restored).
    RestoreContacts => fn restore_contacts(copies: Vec<i64>) -> Vec<crate::contacts::RestoreResult>;

    /// The stored cards of some contacts (at most
    /// [`crate::contacts::MAX_EXPORT`]) or of a whole address book, one after
    /// another, as one vCard file. Nothing is asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact or book,
    /// [`ErrorCode::TooLarge`] over [`crate::contacts::MAX_EXPORT_BYTES`].
    ExportContacts => fn export_contacts(target: crate::contacts::ExportTarget) -> crate::contacts::ContactsExport;

    /// Saves a new list named `name` in address book `book` on its mail
    /// server (`If-None-Match: *`) with `members` (contacts of that book or
    /// plain addresses, at most [`crate::contacts::lists::MAX_ADD_MEMBERS`]),
    /// in the format [`crate::contacts::lists::new_list_format`] decides,
    /// then fetches and stores it. Problems are an outcome
    /// ([`crate::contacts::ContactWrite::Invalid`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown book or member contact,
    /// [`ErrorCode::Refused`] for a read-only book, [`ErrorCode::Busy`] while
    /// a sync runs, the DAV service's errors.
    CreateList => fn create_list(book: DavCollectionId, name: String, members: Vec<crate::contacts::lists::NewMember>) -> crate::contacts::ListSave;

    /// Changes list `list` line by line: a new `name` (needs `revision`),
    /// members to `add` and members to `remove` by key, written only over
    /// the stored version (`If-Match`), which must be `revision` when given
    /// (else `Changed`, nothing written). A saved change can be undone for a
    /// short while ([`crate::contacts::ListSave::undo`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown list or member contact,
    /// [`ErrorCode::Refused`] for a list in a read-only book or one
    /// WeMailIt does not change, [`ErrorCode::Busy`] while a sync runs.
    UpdateList => fn update_list(list: DavItemId, revision: Option<String>, name: Option<String>, add: Vec<crate::contacts::lists::NewMember>, remove: Vec<String>) -> crate::contacts::ListSave;

    /// Undoes list change `undo` (from [`crate::contacts::ListSave::undo`]):
    /// the list as it was, written only over the version the change made.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or expired change,
    /// [`ErrorCode::Busy`] while a sync runs.
    UndoListChange => fn undo_list_change(undo: i64) -> crate::contacts::ListSave;

    /// Copies list `list` (any book, read-only ones too) into writable
    /// address book `book` as a new list, its members as plain addresses.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown list or book,
    /// [`ErrorCode::Refused`] for a read-only book.
    CopyList => fn copy_list(list: DavItemId, book: DavCollectionId) -> crate::contacts::ListSave;

    /// The lists of contact `contact`'s address book, each with the
    /// contact's member key when it is in it. Nothing is asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact.
    ContactLists => fn contact_lists(contact: DavItemId) -> Vec<crate::contacts::ListMembership>;

    /// The possible duplicates among the people of `account` (decision 8),
    /// from the stored index only (decision 9; names, addresses and numbers,
    /// never whole cards): the same email address or phone number
    /// ("Likely"), or numbers only alike or the same full name ("Possible").
    /// Groups marked Not The Same Person are counted, and answered (marked
    /// hidden) with `hidden`. With `of`, only the groups of that one contact,
    /// found by a few indexed lookups (the card's Possible Duplicate line).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails.
    ContactDuplicates => fn contact_duplicates(account: AccountId, hidden: bool, of: Option<DavItemId>) -> crate::contacts::merge::Duplicates;

    /// Marks (`hide`) the contacts given (2 to
    /// [`crate::contacts::merge::MAX_HIDE_CONTACTS`], of one account) Not
    /// The Same Person, or shows them again: remembered here, never written
    /// to a card. Returns how many pairs changed.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for too few or too many contacts, or
    /// contacts of several accounts, [`ErrorCode::NotFound`] for an unknown
    /// contact.
    HideDuplicates => fn hide_duplicates(contacts: Vec<DavItemId>, hide: bool) -> u32;

    /// What merging `contacts` (2 to [`crate::contacts::merge::MAX_MERGE`])
    /// starts from: each contact as stored, its lists, the one kept unless
    /// another is picked, and why they cannot be merged, if so. Nothing is
    /// asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for too few or too many,
    /// [`ErrorCode::NotFound`] for an unknown contact,
    /// [`ErrorCode::Refused`] for a list.
    MergePreview => fn merge_preview(contacts: Vec<DavItemId>) -> crate::contacts::merge::MergePreview;

    /// Merges contacts into the kept one (decisions 12 to 16): copies
    /// first, then the kept contact, the lists and the deletes, each only
    /// over the version read. A newer version of any contact stops it before
    /// anything is written ([`crate::contacts::merge::MergeResult::Changed`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown contact,
    /// [`ErrorCode::Refused`] for contacts of several accounts, a read-only
    /// or list contact, a card WeMailIt does not change, or no room under
    /// Recently Deleted; [`ErrorCode::Busy`] while a sync runs.
    MergeContacts => fn merge_contacts(request: crate::contacts::merge::MergeRequest) -> crate::contacts::merge::MergeResult;

    /// Tries the steps of merge `merge` that did not finish again.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or expired merge,
    /// [`ErrorCode::Busy`] while a sync runs.
    FinishMerge => fn finish_merge(merge: i64) -> crate::contacts::merge::MergeResult;

    /// Undoes merge `merge` (decision 17): the merged-away contacts put back,
    /// the lists and the kept contact as they were, each only over the
    /// version the merge made; what changed since stays, its copy under
    /// Recently Deleted.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or expired merge,
    /// [`ErrorCode::Busy`] while a sync runs.
    UndoMerge => fn undo_merge(merge: i64) -> crate::contacts::merge::MergeUndo;

    /// The contacts sync of `account` for background sync
    /// ([`crate::background`]): the hosts run it after a background mail
    /// sync of the account, in the same sync slot, so it never runs beside
    /// that sync, and drop it (it gives way) when the person presses Sync.
    /// It runs only when due: [`crate::contacts::CONTACTS_BACKGROUND_INTERVAL`]
    /// after the account's last contacts sync that synced,
    /// [`crate::contacts::CONTACTS_BACKGROUND_RETRY`] after one that did
    /// not (no contacts service found, sign-in refused, unavailable, a
    /// storage limit, another error), so a mail host without CardDAV is
    /// asked at most hourly. Never while another contacts sync of the
    /// account or of the owner runs. A [`OwnerHandle::sync_contacts`] asked
    /// meanwhile joins it; if it then gives way, the sync goes on by itself.
    /// A refused sign-in never marks or deletes the saved password.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails. How the sync ended is in
    /// the answer, not an error.
    SyncContactsInBackground => fn sync_contacts_in_background(account: AccountId) -> crate::contacts::ContactsBackground;

    /// The calendars (event calendars only, hidden ones too) of every
    /// account the handle sees, on each account's current mail host, with
    /// each account's calendar sync, and whether the person has asked for
    /// calendars once ([`crate::calendar`]). Nothing is asked of a server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    Calendars => fn calendars() -> crate::calendar::CalendarList;

    /// Starts a calendar sync of `account` (finding its calendars on its
    /// mail host, then syncing each; read-only), or joins the one running,
    /// and waits for it at most `wait`. Remembers that the person asked
    /// for calendars, so background sync looks for them from then on.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails. How the sync ended is in
    /// the state, not an error.
    SyncCalendars => fn sync_calendars(account: AccountId, wait: Duration) -> crate::calendar::CalendarSync;

    /// The calendar sync of `account` and its events stored.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails.
    CalendarSyncOf => fn calendar_sync(account: AccountId) -> crate::calendar::CalendarSync;

    /// Shows or hides a calendar in WeMailIt (never sent to the server).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's, a task-only or a
    /// missing calendar, [`ErrorCode::Internal`] if the store fails.
    SetCalendarShown => fn set_calendar_shown(calendar: DavCollectionId, shown: bool) -> crate::calendar::Calendar;

    /// The occurrences of events of the shown calendars in a range, from
    /// the index (no stored item is read, no server asked), within the
    /// caps of [`crate::calendar`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for a range that is empty or longer
    /// than [`crate::calendar::MAX_RANGE_SECONDS`] or an unknown zone,
    /// [`ErrorCode::Internal`] if the store fails.
    CalendarEvents => fn calendar_events(query: crate::calendar::EventQuery) -> crate::calendar::EventRange;

    /// One event (a series or a changed occurrence) with its details, from
    /// the index.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing event,
    /// [`ErrorCode::Internal`] if the store fails.
    CalendarEvent => fn calendar_event(event: CalendarEventId) -> crate::calendar::EventDetails;

    /// Searches the stored events of the shown calendars, from two years
    /// back to two years ahead ([`crate::calendar::search`]): nothing is
    /// asked of the mail server. Each event shows once (a series at its
    /// next occurrence, else its latest one); upcoming ones first. The
    /// words are never logged.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for text over
    /// [`crate::calendar::search::MAX_SEARCH_CHARS`] characters or
    /// [`crate::calendar::search::MAX_SEARCH_WORDS`] words, or an unknown
    /// zone; [`ErrorCode::Busy`] when the owner's or the engine's events
    /// queries are all taken; [`ErrorCode::Internal`] if the store fails.
    SearchCalendarEvents => fn search_calendar_events(search: crate::calendar::search::EventSearch) -> crate::calendar::search::SearchResults;

    /// The busy times of the people of a meeting (the Scheduling Assistant,
    /// [`crate::calendar::freebusy`]): asked of the mail server of the
    /// account of `query.calendar` (the person's own), through that account,
    /// about the account itself and the people on that mail server only;
    /// people outside it are never named. Busy, tentative and away times
    /// only, never a title or anything else of anyone's events. Nothing is
    /// stored. How the calendar service answered is the outcome, not an
    /// error.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign calendar,
    /// [`ErrorCode::InvalidInput`] for a range that is empty or longer than
    /// [`crate::calendar::freebusy::MAX_FREE_BUSY_SECONDS`], more than
    /// [`crate::calendar::freebusy::MAX_FREE_BUSY_PEOPLE`] people or one that
    /// is not an email address.
    CalendarFreeBusy => fn calendar_free_busy(query: crate::calendar::freebusy::FreeBusyQuery) -> crate::calendar::freebusy::FreeBusy;

    /// Checks that `calendar` is one of the owner's shown event calendars
    /// in the accounts this handle sees (before a request's body is read),
    /// and its account.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign calendar.
    CheckCalendar => fn check_calendar(calendar: DavCollectionId) -> crate::calendar::write::EventTarget;

    /// Checks that `event` is one of the owner's events in the accounts this
    /// handle sees (before a request's body is read), and its account and
    /// calendar.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign event.
    CheckCalendarEvent => fn check_calendar_event(event: CalendarEventId) -> crate::calendar::write::EventTarget;

    /// The editor of `event` (or of one `occurrence` of its series, frame
    /// seconds): the fields read from the stored item, which are locked,
    /// and why it cannot be changed, if it cannot.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing event.
    CalendarEventEditor => fn calendar_event_editor(event: CalendarEventId, occurrence: Option<i64>) -> crate::calendar::write::EventEditor;

    /// Saves a new event in `calendar` on its mail server
    /// (`If-None-Match: *`), then fetches and stores it. The people the
    /// calendar server then tells are checked against `gate` first and
    /// counted in it (so are update, delete with `tell`, restore, and every
    /// answer WeMailIt sends); too many is [`ErrorCode::TooLarge`] and
    /// nothing is written.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign calendar,
    /// [`ErrorCode::Refused`] for a read-only one, [`ErrorCode::Busy`],
    /// DAV errors. Field problems are [`crate::calendar::write::EventWrite::Invalid`].
    CreateCalendarEvent => fn create_calendar_event(calendar: DavCollectionId, fields: crate::calendar::edit::EventFields, gate: crate::calendar::meeting::SendGate) -> crate::calendar::write::EventWrite;

    /// Changes `event` (or one `occurrence` of its series) from `base` (what
    /// the editor read) to `fields`, against `revision`: only the edited
    /// lines of the stored item change; `If-Match` the stored version.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::create_calendar_event`]; meetings and other events
    /// WeMailIt does not change are [`ErrorCode::Refused`].
    UpdateCalendarEvent => fn update_calendar_event(event: CalendarEventId, occurrence: Option<i64>, revision: String, base: crate::calendar::edit::EventFields, fields: crate::calendar::edit::EventFields, gate: crate::calendar::meeting::SendGate) -> crate::calendar::write::EventWrite;

    /// Moves `event` (the whole item: a series with its changed days) to
    /// `calendar`, or copies it there as a new event without people
    /// ([`crate::calendar::transfer`]). A move needs `revision` (the version
    /// read) and keeps a copy under Recently Deleted before the original
    /// leaves its calendar.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign event or calendar;
    /// [`ErrorCode::Refused`] for a read-only calendar chosen, a move out of
    /// a read-only one, a meeting to another account or one the calendar
    /// server did not move; [`ErrorCode::InvalidInput`] for the same
    /// calendar or a move without `revision`; DAV errors.
    TransferCalendarEvent => fn transfer_calendar_event(event: CalendarEventId, calendar: DavCollectionId, mode: crate::calendar::transfer::TransferMode, revision: Option<String>) -> crate::calendar::transfer::EventTransfer;

    /// The moves of events between calendars that ended half done, whose
    /// outcome is not known, or that stopped between their steps, each with
    /// where the event is now (both calendars read again).
    ///
    /// # Errors
    ///
    /// Store errors.
    OpenCalendarTransfers => fn open_calendar_transfers() -> Vec<crate::calendar::transfer::OpenTransfer>;

    /// Subscribes account `account` to the calendar at `address`
    /// ([`crate::calendar::subscribe`]): the address is checked
    /// (`https` only, port 443, no private or local address, also after
    /// every redirect and once its name is looked up), read once by this
    /// engine (at most 5 MB, 20 seconds, 3 redirects), and kept as a
    /// read-only calendar of WeMailIt's own, never on the mail server. A
    /// refusal keeps nothing.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign account;
    /// [`ErrorCode::Refused`] when the account has 20 subscriptions.
    SubscribeCalendar => fn subscribe_calendar(account: AccountId, address: String, name: Option<String>, refresh: crate::calendar::subscribe::Refresh) -> crate::calendar::subscribe::SubscribeOutcome;

    /// Reads subscribed calendar `calendar` again now (Try Now). A failure
    /// changes nothing stored.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown, foreign or removed one.
    RefreshCalendarSubscription => fn refresh_calendar_subscription(calendar: DavCollectionId) -> crate::calendar::subscribe::RefreshOutcome;

    /// Renames subscribed calendar `calendar` and changes how often it is
    /// read (each when given).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`]; [`ErrorCode::InvalidInput`] for an empty name.
    UpdateCalendarSubscription => fn update_calendar_subscription(calendar: DavCollectionId, name: Option<String>, refresh: Option<crate::calendar::subscribe::Refresh>) -> crate::calendar::Calendar;

    /// Removes subscribed calendar `calendar`: kept with its events under
    /// Recently Deleted for 30 days.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`].
    RemoveCalendarSubscription => fn remove_calendar_subscription(calendar: DavCollectionId) -> ();

    /// Puts removed subscription `calendar` back as it was.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`].
    RestoreCalendarSubscription => fn restore_calendar_subscription(calendar: DavCollectionId) -> crate::calendar::Calendar;

    /// The subscriptions removed in the last 30 days.
    ///
    /// # Errors
    ///
    /// Store errors.
    RemovedCalendarSubscriptions => fn removed_calendar_subscriptions() -> Vec<crate::calendar::subscribe::RemovedSubscription>;

    /// Reads again the subscriptions due (a few each time; background sync).
    ///
    /// # Errors
    ///
    /// Store errors.
    RefreshDueSubscriptions => fn refresh_due_subscriptions() -> crate::calendar::subscribe::SubscriptionsRefreshed;

    /// Reads calendar file `raw` (named `file_name`) for an import into
    /// `calendar` ([`crate::calendar::subscribe`], decision 15): at most
    /// 5 MB and 2,000 events; kept for this person for 30 minutes.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign calendar;
    /// [`ErrorCode::Refused`] for a read-only one or a file that cannot be
    /// read.
    ReadCalendarFile => fn read_calendar_file(file_name: String, raw: Vec<u8>, calendar: DavCollectionId) -> crate::calendar::subscribe::ImportPreview;

    /// The preview of file `token` for another calendar.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::read_calendar_file`]; [`ErrorCode::NotFound`] for
    /// a file no longer kept.
    PreviewCalendarImport => fn preview_calendar_import(token: String, calendar: DavCollectionId) -> crate::calendar::subscribe::ImportPreview;

    /// Adds the events `uids` (at most 50) of file `token` to `calendar` as
    /// the person's own events without people, skipping those already
    /// there.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::preview_calendar_import`];
    /// [`ErrorCode::InvalidInput`] for more than 50.
    ImportCalendarEvents => fn import_calendar_events(token: String, calendar: DavCollectionId, uids: Vec<String>) -> crate::calendar::subscribe::ImportAdded;

    /// Forgets file `token` (the window closed).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] when no such file is kept for the person
    /// (never read, forgotten already, expired, or another person's).
    ForgetCalendarImport => fn forget_calendar_import(token: String) -> ();

    /// Exports `calendar` (one of the owner's own or shared with the owner,
    /// read only too) as one calendar file made from the stored copy
    /// ([`crate::calendar::export`]): every event, or with `dates` only those
    /// with a day between them (a repeating event whole). Nothing is asked of
    /// the mail server; nothing changes. No events: `count` 0 and no file.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign calendar;
    /// [`ErrorCode::Refused`] for a subscribed one; [`ErrorCode::TooLarge`]
    /// past [`crate::calendar::export::MAX_EXPORT_BYTES`];
    /// [`ErrorCode::InvalidInput`] for dates that are not days, in the wrong
    /// order or too far apart, or a zone that is not IANA.
    ExportCalendar => fn export_calendar(calendar: DavCollectionId, dates: Option<crate::calendar::export::ExportDates>) -> crate::calendar::export::CalendarExport;

    /// The person's choice for an open move (`id`, from
    /// [`OwnerHandle::open_calendar_transfers`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign move; DAV errors.
    ResolveCalendarTransfer => fn resolve_calendar_transfer(id: i64, choice: crate::calendar::transfer::TransferChoice) -> crate::calendar::transfer::TransferResolved;

    /// "This One And All After It": splits the series `event` at its
    /// `occurrence` (frame seconds) into the series before it and a new
    /// series from it on, written with `fields` (from `base`, what the series
    /// reads as now, against `revision`). The new series is written and
    /// checked before the original is ended; the split is recorded first
    /// and a copy of the series kept under Recently Deleted, so one that
    /// ends half done is shown with its choices
    /// ([`OwnerHandle::open_calendar_transfers`]). The first occurrence is
    /// the whole series (as [`OwnerHandle::update_calendar_event`]).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown or foreign event;
    /// [`ErrorCode::Refused`] for a meeting, a read-only calendar, a series
    /// WeMailIt does not split or a day that is not one of the series';
    /// DAV errors.
    SplitCalendarSeries => fn split_calendar_series(event: CalendarEventId, occurrence: i64, revision: String, base: crate::calendar::edit::EventFields, fields: crate::calendar::edit::EventFields, gate: crate::calendar::meeting::SendGate) -> crate::calendar::transfer::SeriesSplit;

    /// Deletes `event` (`series`: the whole event, kept under Recently
    /// Deleted first) or one occurrence of its series (an `EXDATE`).
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::update_calendar_event`].
    DeleteCalendarEvent => fn delete_calendar_event(event: CalendarEventId, occurrence: Option<i64>, series: bool, revision: String, tell: bool, gate: crate::calendar::meeting::SendGate) -> crate::calendar::write::EventDelete;

    /// Answers `event`, someone else's meeting in the account's calendar
    /// (accepted, tentative or declined): written into the event, and told
    /// to the organizer when `send_reply` (by the calendar server, or by
    /// WeMailIt for an event it answers for). An event that does not name
    /// the account's address among its people is answered as that address
    /// only with `answer_as_self` (the person chose Answer As, Meetings D3).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an event not the owner's;
    /// [`ErrorCode::Refused`] for an event that is not an invitation, a
    /// cancelled one or a read-only calendar; a problem on `answerAsSelf`
    /// for an event that does not name the account without it.
    AnswerCalendarEvent => fn answer_calendar_event(event: CalendarEventId, answer: crate::calendar::PartStat, revision: String, send_reply: bool, answer_as_self: bool, gate: crate::calendar::meeting::SendGate) -> crate::calendar::meeting::EventAnswer;

    /// The invitation in `message` (its first calendar part WeMailIt
    /// reads), with what the account has of it; `None` without one;
    /// conflicts placed in `time_zone` (the viewer's; else the calendar
    /// settings' zone, else UTC). Reads only: nothing is changed or sent (the
    /// account's own copy may be fetched from its calendar server and
    /// stored).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a message not the owner's.
    MessageInvitation => fn message_invitation(message: MessageId, time_zone: Option<String>) -> Option<crate::calendar::meeting::InvitationCard>;

    /// Answers the invitation in `message`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a message or calendar not the owner's;
    /// [`ErrorCode::Refused`] when it cannot be answered (Junk, not sent by
    /// its organizer, …).
    AnswerInvitation => fn answer_invitation(message: MessageId, answer: crate::calendar::meeting::InvitationAnswer, gate: crate::calendar::meeting::SendGate) -> crate::calendar::meeting::InvitationAction;

    /// Add To My Calendar Only: adds the new invitation in `message`, which
    /// does not name the account's address, to `calendar` as the person's
    /// own event, without organizer or people; nothing is sent, now or
    /// later.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::answer_invitation`].
    AddInvitationToCalendar => fn add_invitation_to_calendar(message: MessageId, calendar: DavCollectionId) -> crate::calendar::meeting::InvitationAction;

    /// Updates the account's event from the newer invitation in `message`
    /// (nothing is sent). An unverified sender needs `confirm_unverified`.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::answer_invitation`].
    UpdateFromInvitation => fn update_from_invitation(message: MessageId, revision: String, confirm_unverified: bool) -> crate::calendar::meeting::InvitationAction;

    /// Removes the event cancelled by `message` from the account's
    /// calendar (kept under Recently Deleted; nobody is told). An unverified
    /// sender needs `confirm_unverified`.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::answer_invitation`].
    RemoveFromInvitation => fn remove_from_invitation(message: MessageId, revision: String, confirm_unverified: bool) -> crate::calendar::meeting::InvitationAction;

    /// Events under Recently Deleted (30 days), newest first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    DeletedCalendarEvents => fn deleted_calendar_events() -> Vec<crate::calendar::write::DeletedEvent>;

    /// Puts deleted events back on their calendars (`If-None-Match: *`).
    /// A meeting of the account's with people is put back only with
    /// `invite_again`: the calendar server then invites them again.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for no or too many, or a meeting with
    /// people without `invite_again`; [`ErrorCode::NotFound`] when any copy
    /// is unknown (nothing is restored).
    RestoreCalendarEvents => fn restore_calendar_events(copies: Vec<i64>, invite_again: bool, gate: crate::calendar::meeting::SendGate) -> Vec<crate::calendar::write::EventRestoreResult>;

    /// Settings → Calendar of the person (defaults until saved).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    CalendarSettings => fn calendar_settings() -> crate::calendar::write::CalendarSettings;

    /// Saves Settings → Calendar (or answers what is wrong with them).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SetCalendarSettings => fn set_calendar_settings(settings: crate::calendar::write::CalendarSettings) -> std::result::Result<crate::calendar::write::CalendarSettings, Vec<crate::contacts::edit::FieldProblem>>;

    /// The reminders due in `[from, to)` (at most eight days), not
    /// dismissed, with snoozed ones at their snooze's end.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for a wrong window or zone.
    CalendarReminders => fn calendar_reminders(from: i64, to: i64, time_zone: String) -> Vec<crate::calendar::write::Reminder>;

    /// Dismisses or snoozes the reminder of one occurrence of `event`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for another owner's or a missing event,
    /// [`ErrorCode::InvalidInput`] for an occurrence that is not the
    /// event's or a snooze out of range.
    SetReminderState => fn set_reminder_state(event: CalendarEventId, occurrence: i64, action: crate::calendar::write::ReminderAction) -> ();

    /// The calendar sync of `account` for background sync, after its mail
    /// and contacts syncs in the same slot: only once the person asked for
    /// calendars, and when due (the contacts waits: 15 minutes after a
    /// sync, an hour after anything else). Never while another calendar or
    /// contacts sync of the owner runs.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account,
    /// [`ErrorCode::Internal`] if the store fails.
    SyncCalendarsInBackground => fn sync_calendars_in_background(account: AccountId) -> crate::calendar::CalendarBackground;

    /// Composes `draft` and sends it over the account's SMTP submission server.
    ///
    /// Returns as soon as the SMTP server has accepted the message: the
    /// [`SendOutcome::report`] lists accepted and refused recipients. The copy for
    /// the Sent folder (IMAP `APPEND` with `\Seen`, then a sync of that folder) is
    /// saved **afterwards in the background**; [`SendOutcome::sent_copy`] resolves
    /// to its outcome. A failed Sent copy is never an error: the message went out
    /// and must not be resent.
    ///
    /// With an idempotency `key`, a repeated call within
    /// [`EngineLimits::send_key_retention`] does not send again: it returns the
    /// first call's report with [`SendOutcome::replayed`] set (or
    /// [`ErrorCode::Busy`] while the first call is still sending). The send runs
    /// in its own task: dropping the returned future does not cancel a submission
    /// in progress, and its outcome is still recorded under the key.
    ///
    /// The draft is checked against [`EngineLimits`] (size, recipients,
    /// attachments) before anything is contacted. The sender is the account's
    /// display name and address. The SMTP login is [`AccountConfig::login_name`];
    /// the password is the account's SMTP password if one was set with
    /// [`OwnerHandle::set_smtp_password`], else its IMAP password.
    ///
    /// # Errors
    ///
    /// Nothing was sent for: [`ErrorCode::NotFound`] (unknown account or linked
    /// message), [`ErrorCode::InvalidInput`], [`ErrorCode::TooLarge`],
    /// [`ErrorCode::ConnectionFailed`], [`ErrorCode::AuthenticationFailed`],
    /// [`ErrorCode::ServerRejected`] (also when all recipients were refused; see
    /// [`MailError::rejected`]), [`ErrorCode::Busy`].
    ///
    /// [`ErrorCode::OutcomeUnknown`]: the connection failed after the whole message
    /// was transmitted (or an earlier send with the key was interrupted); it may
    /// have been sent. Do not resend automatically.
    SendMessage => fn send_message(account: AccountId, draft: Draft, key: Option<IdempotencyKey>) -> SendOutcome;

    /// The account's Drafts folder (see [`drafts`](self::drafts)): the one
    /// chosen, else the one the server marks `\Drafts`, else one named
    /// "Drafts". From the stored folder list; contacts no server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account (also another owner's),
    /// [`ErrorCode::Internal`] if the store fails.
    DraftsFolderOf => fn drafts_folder(account: AccountId) -> DraftsFolder;

    /// What to do when the account has no Drafts folder: make one on the
    /// server ([`DraftsFolderChoice::Create`]; nothing is made when there
    /// already is one) or use a folder of the account
    /// ([`DraftsFolderChoice::Choose`], remembered).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account or folder (also another
    /// owner's, or another account's folder), [`ErrorCode::InvalidInput`] for
    /// a folder that cannot hold drafts (Trash, Junk, virtual folders),
    /// [`ErrorCode::Refused`] when the server does not make the folder,
    /// [`ErrorCode::Busy`] while the account syncs, connection errors.
    SetDraftsFolder => fn set_drafts_folder(account: AccountId, choice: DraftsFolderChoice) -> DraftsFolder;

    /// Saves `draft` in the Drafts folder of `account` (see
    /// [`drafts`](self::drafts)): the new copy first (IMAP `APPEND` with
    /// `\Draft \Seen`), then the copy named by [`Draft::saved_copy`] is
    /// replaced (`REPLACE`) or removed, only when it is this engine's own copy
    /// of this draft. A copy of the draft changed elsewhere is kept, and this
    /// one is saved as a new draft ([`DraftNote::NewerCopyElsewhere`]).
    ///
    /// `draft_id` is the id the last save returned (`None` for a new draft).
    /// No recipient is needed; the sending limits apply, and a draft over
    /// [`LARGE_DRAFT`] is saved automatically at most every
    /// [`LARGE_DRAFT_INTERVAL`] (`manual`: the person asked, at most every
    /// [`MANUAL_LARGE_DRAFT_INTERVAL`]). The original's files of a forward ([`Draft::forward_attachments`]) are
    /// copied into the draft at its first save; files of the saved copy are
    /// kept with [`Draft::kept_attachments`]. One save per draft at a time.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account, saved copy or linked
    /// message (also another owner's, or a saved copy outside a Drafts
    /// folder), [`ErrorCode::InvalidInput`], [`ErrorCode::TooLarge`],
    /// [`ErrorCode::Refused`] with field [`crate::DRAFTS_FOLDER_FIELD`] when
    /// the account has no Drafts folder (or for a read-only one),
    /// [`ErrorCode::ServerRejected`] with field [`crate::MAILBOX_FULL_FIELD`]
    /// when the mailbox is full, [`ErrorCode::Busy`] (being saved, saved too
    /// recently, the account syncs), connection errors.
    SaveDraft => fn save_draft(account: AccountId, draft_id: Option<String>, draft: Draft, manual: bool) -> DraftSaved;

    /// A saved draft, read back for the composer: only a message in its
    /// account's Drafts folder. Downloads it once if it is not stored.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown message, another owner's, or one
    /// that is not in a Drafts folder; [`ErrorCode::TooLarge`] for a draft
    /// larger than WeMailIt downloads; connection errors.
    OpenDraft => fn open_draft(message: MessageId) -> OpenedDraft;

    /// After a save found the draft changed elsewhere
    /// ([`DraftNote::NewerCopyElsewhere`]): keeps this composer's copy or the
    /// other one, and moves the copy not kept to Trash (with the other
    /// draft's older copies this engine wrote), never removing it for good.
    /// Right before the move, the copies are checked on the server; a copy
    /// changed again meanwhile moves nothing and answers
    /// [`ChoiceOutcome::ChangedAgain`] with the copy to compare now. See
    /// [`drafts`](self::drafts).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a copy that is not a draft of this owner
    /// (also another owner's), for this composer's copy when it is not this
    /// engine's copy of `draft_id`, and for an other copy in another folder;
    /// [`ErrorCode::InvalidInput`] for a malformed draft id or the same copy
    /// twice; [`ErrorCode::Refused`] for an account without a Trash folder,
    /// when the server cannot move messages safely, or when the move did
    /// not happen (both copies are kept); [`ErrorCode::Busy`]
    /// while the draft is saved or the account syncs; connection errors.
    ChooseDraftCopy => fn choose_draft_copy(choice: DraftChoice) -> DraftChosen;

    /// Save To Sent for a draft kept as the person's copy of a sent message
    /// whose copy in Sent failed ([`crate::DraftEntry::sent_copy_missing`]): puts the
    /// message as it was sent in Sent (unless Sent has it already), then the
    /// draft leaves Drafts as after a send. A repeat with the same `key`
    /// answers the first outcome ([`SavedToSent::replayed`]) and never saves
    /// twice.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a message that is not a draft of this
    /// owner; [`ErrorCode::Refused`] when nothing waits to be saved to Sent,
    /// the account has no Sent folder or it is read-only;
    /// [`ErrorCode::ServerRejected`] with field [`crate::MAILBOX_FULL_FIELD`]
    /// when the mailbox is full; [`ErrorCode::Busy`] while it runs or the
    /// account syncs; connection errors. The draft stays after every error.
    SaveDraftToSent => fn save_draft_to_sent(message: MessageId, key: IdempotencyKey) -> SavedToSent;

    /// Whether [`OwnerHandle::send_message`] with `key` from `account` would
    /// answer from an earlier send with that key (its report, `Busy` while it
    /// is still sending, or an unknown outcome) instead of sending: such a
    /// repeat never sends, so a front-end answers it without checking the
    /// draft's link or the original's attachments again. Contacts no server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown account (also another owner's),
    /// [`ErrorCode::Internal`] if the store fails.
    SendKeyRecorded => fn send_key_recorded(account: AccountId, key: IdempotencyKey) -> bool;

    /// Sets or clears `\Seen` (read) and `\Flagged` on the server for the
    /// selected messages, then stores exactly the flags the server reports. Uses
    /// `+FLAGS`/`-FLAGS`, so other flags (also ones another client changes at the
    /// same time) are left alone; for the same flag the last change wins.
    ///
    /// The selection is checked as described at [`ActionSelection`]: everything
    /// in its folder, at most [`EngineLimits::max_action_messages`] messages. The
    /// action waits up to [`EngineLimits::action_lock_wait`] for a running sync
    /// of the account and takes at most [`EngineLimits::action_timeout`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for an unknown folder, or a message or
    /// conversation that is not in it (or belongs to someone else);
    /// [`ErrorCode::InvalidInput`] for an empty selection or change, too many
    /// messages or a folder that cannot hold messages; [`ErrorCode::Refused`]
    /// for a read-only folder or a server that refuses the change (`NOPERM`,
    /// `CANNOT`); [`ErrorCode::Busy`] while a sync keeps running or at the
    /// connection limits; connection, authentication, server and timeout errors.
    SetFlags => fn set_flags(selection: ActionSelection, change: FlagChange) -> ActionReport;

    /// Marks the unread messages of `conversation` **in `folder`** as read (the
    /// reading pane calls this once a conversation has been open for a moment;
    /// opening a message never marks it read by itself). Does not connect when
    /// nothing there is unread.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::set_flags`].
    MarkReadOnOpen => fn mark_read_on_open(folder: FolderId, conversation: ConversationId) -> ActionReport;

    /// Puts a tag's keyword on the selected messages **in their folder**, or
    /// takes it off ([`crate::tags`], design/mockups/tags.html). The keyword
    /// is a checked [`crate::tags::Keyword`] the host took from the person's
    /// own tag list, never client text. Putting it on is refused before
    /// anything is sent when the folder's `PERMANENTFLAGS` keeps no new
    /// keywords and does not list this one (D8). Each result's `before`
    /// says whether the message had the keyword just before (`keyword`), for
    /// Undo (D15).
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::set_flags`]; [`ErrorCode::Refused`] also for a folder
    /// that keeps no new keywords, and for one opened read-only (then
    /// [`OwnerHandle::keyword_rules`] says `read_only` afterwards).
    SetKeyword => fn set_keyword(selection: ActionSelection, change: crate::tags::KeywordChange) -> ActionReport;

    /// What `folder`'s mail server said about keeping keywords the last time
    /// WeMailIt opened it to change tags (D8), or to change other mail and
    /// found it read-only, or synced it and found it limiting tags (read-only,
    /// or keeping no new keywords); `None` when not known, or when the last
    /// sync found no limit. Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for a folder that is not the owner's (or not
    /// visible to this handle).
    KeywordRulesOf => fn keyword_rules(folder: FolderId) -> Option<crate::tags::KeywordRules>;

    /// Every keyword on the owner's stored messages (the accounts this handle
    /// sees, folders other than Junk and Trash), with how many conversations
    /// and messages carry it; system flags and marks left out. For the tag
    /// counts and Found In Your Mail. Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    KeywordCounts => fn keyword_counts() -> Vec<crate::tags::KeywordCount>;

    /// How many conversations and messages carry each of `keywords` (the
    /// listed tags' keywords), counted by name in a query of their own, so a
    /// tag is counted however many other keywords the mail has. Keywords on
    /// no message are left out. Same scope as [`OwnerHandle::keyword_counts`].
    /// Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    KeywordCountsOf => fn keyword_counts_of(keywords: Vec<crate::tags::Keyword>) -> Vec<crate::tags::KeywordCount>;

    /// A tag's own list (D9): the conversations with a stored message
    /// carrying `keyword`, in every account this handle sees and every folder
    /// except Junk and Trash, newest first, each with the folder of its
    /// newest such message. Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    KeywordConversations => fn keyword_conversations(keyword: crate::tags::Keyword, paging: Paging) -> SearchPage;

    /// Where `keyword` is on the owner's stored messages, folder by folder,
    /// in every folder except Trash (for taking a tag off all mail when it
    /// is removed from the list, D16). Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    KeywordPlacesOf => fn keyword_places(keyword: crate::tags::Keyword) -> crate::tags::KeywordPlaces;

    /// The desktop app's tag list (D5; the server keeps its own): the
    /// owner's listed tags by name (D21), then those removed in the last 30
    /// days, the latest removal first. Only reads, so it never waits for a
    /// sync's writes: entries removed 30 days ago or more are left out, and
    /// the next create, adopt or Add The Five Common Tags deletes them (only
    /// the list entry; the mail keeps its keyword). One list for all the
    /// owner's accounts (D19). Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TagList => fn tag_list() -> Vec<crate::tags::TagEntry>;

    /// The owner's tag `id`, listed or removed in the last 30 days; `None`
    /// for an id that is not one of the owner's tags (or removed longer ago).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TagOf => fn tag(id: i64) -> Option<crate::tags::TagEntry>;

    /// Creates a tag called `name` (checked with
    /// [`crate::tags::check_tag_name`]) in `color`, or the colour fewest
    /// listed tags have. Its keyword is made from the name once (D2). A tag
    /// removed in the last 30 days with the same name comes back instead.
    /// A refusal (full list, taken name, too many rows) is the `Err` of the
    /// result.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for a name that cannot be a tag name;
    /// [`ErrorCode::Internal`] if the store fails.
    CreateTag => fn create_tag(name: String, color: Option<crate::tags::TagColor>) -> crate::tags::TagChange;

    /// Adds `keyword`, found on the owner's stored mail outside Junk and
    /// Trash, to the tag list (D4), with the name Found In Your Mail shows.
    /// A keyword on none of the owner's mail is
    /// [`crate::tags::TagRefusal::NotOnMail`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    AdoptTag => fn adopt_tag(keyword: crate::tags::Keyword, color: Option<crate::tags::TagColor>) -> crate::tags::TagChange;

    /// Adds the five common tags (D3) not listed yet; how many were added.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    AddCommonTags => fn add_common_tags() -> usize;

    /// Renames the owner's listed tag `id` and/or changes its colour (D17;
    /// the keyword stays, no mail changes). Both or neither change.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for a name that cannot be a tag name;
    /// [`ErrorCode::Internal`] if the store fails.
    ChangeTag => fn change_tag(id: i64, name: Option<String>, color: Option<crate::tags::TagColor>) -> crate::tags::TagChange;

    /// Removes the owner's listed tag `id` from the list (D16): kept under
    /// Recently Removed for 30 days. The mail keeps the keyword.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RemoveTag => fn remove_tag(id: i64) -> crate::tags::TagChange;

    /// Puts the owner's tag `id`, removed in the last 30 days, back on the
    /// list (D16).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RestoreTag => fn restore_tag(id: i64) -> crate::tags::TagChange;

    /// The owner's saved searches (design/mockups/search.html D24): the
    /// listed ones by name, then the removed ones (kept, never deleted), the
    /// latest removal first. Words, filters and scope only; nothing runs.
    /// Only reads. Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SavedSearches => fn saved_searches() -> Vec<crate::model::SavedSearch>;

    /// Saves a search as `name` (1 to 60 characters), at most 20 listed. Its
    /// account and folders must be the owner's (else not found). A refusal
    /// (full list, too many rows) is the `Err` of the result.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidInput`] for a bad name or query;
    /// [`ErrorCode::NotFound`] for an account or folder that is not the
    /// owner's; [`ErrorCode::Internal`] if the store fails.
    CreateSavedSearch => fn create_saved_search(name: String, query: crate::model::SavedSearchQuery) -> crate::model::SavedSearchChange;

    /// Renames the owner's listed saved search `id` and/or replaces what it
    /// searches for.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::create_saved_search`].
    ChangeSavedSearch => fn change_saved_search(id: i64, name: Option<String>, query: Option<crate::model::SavedSearchQuery>) -> crate::model::SavedSearchChange;

    /// Removes the owner's listed saved search `id` (kept for Undo, never
    /// deleted; no mail is touched).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RemoveSavedSearch => fn remove_saved_search(id: i64) -> crate::model::SavedSearchChange;

    /// Puts the owner's removed saved search `id` back on the list
    /// (Undo).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RestoreSavedSearch => fn restore_saved_search(id: i64) -> crate::model::SavedSearchChange;

    /// The owner's signatures (design/mockups/signatures-templates.html),
    /// listed by name then those removed in the last 30 days; the two
    /// defaults of each account this handle sees (a removed signature reads
    /// as No Signature); the "-- " setting. One list for all the owner's
    /// accounts. Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SignatureList => fn signature_list() -> crate::signatures::SignatureList;

    /// The owner's signature `id` with its pictures; `None` for any other id.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SignatureOf => fn signature(id: i64) -> Option<crate::signatures::Signature>;

    /// Creates a signature: checked and cleaned first (D4, D5, D12, D13).
    /// Field problems and refusals (full list, taken name) are the `Err` of
    /// the result.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    CreateSignature => fn create_signature(input: crate::signatures::SignatureInput) -> crate::signatures::ItemSave<crate::signatures::Signature>;

    /// Saves the owner's listed signature `id` (its pictures replaced by the
    /// ones sent). As [`OwnerHandle::create_signature`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SaveSignature => fn save_signature(id: i64, input: crate::signatures::SignatureInput) -> crate::signatures::ItemSave<crate::signatures::Signature>;

    /// Moves the owner's listed signature `id` to Recently Removed (D26).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RemoveSignature => fn remove_signature(id: i64) -> crate::signatures::ItemChange<crate::signatures::Signature>;

    /// Puts the owner's signature `id`, removed in the last 30 days, back.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RestoreSignature => fn restore_signature(id: i64) -> crate::signatures::ItemChange<crate::signatures::Signature>;

    /// Sets the two defaults of `account` (D2): each a listed signature of
    /// the owner, or `None` for No Signature. An account this handle does
    /// not see is [`crate::signatures::ItemRefusal::AccountNotFound`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SetSignatureDefaults => fn set_signature_defaults(account: AccountId, new_messages: Option<i64>, replies: Option<i64>) -> crate::signatures::ItemChange<()>;

    /// Turns the "-- " line above the plain text signature on or off (D7).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SetSignatureDashLine => fn set_signature_dash_line(on: bool) -> ();

    /// The owner's templates (listed by name, then those removed in the last
    /// 30 days) and the bytes their files take. One list for all accounts
    /// (D19). Never connects.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TemplateList => fn template_list() -> crate::signatures::TemplateList;

    /// The owner's template `id`; `None` for any other id.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TemplateOf => fn template(id: i64) -> Option<crate::signatures::Template>;

    /// One file of the owner's template `id`, with its bytes; `None` for any
    /// other.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    TemplateFileOf => fn template_file(id: i64, file: i64) -> Option<crate::signatures::TemplateFileData>;

    /// Creates a template: checked and cleaned first (D12, D23), its files
    /// within the owner's 100 MB. A For account this handle does not see is
    /// refused.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    CreateTemplate => fn create_template(input: crate::signatures::TemplateInput) -> crate::signatures::ItemSave<crate::signatures::Template>;

    /// Saves the owner's listed template `id`: its files become the kept
    /// ones, then the new ones. As [`OwnerHandle::create_template`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SaveTemplate => fn save_template(id: i64, input: crate::signatures::TemplateInput) -> crate::signatures::ItemSave<crate::signatures::Template>;

    /// Moves the owner's listed template `id` to Recently Removed (D26).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RemoveTemplate => fn remove_template(id: i64) -> crate::signatures::ItemChange<crate::signatures::Template>;

    /// Puts the owner's template `id`, removed in the last 30 days, back.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RestoreTemplate => fn restore_template(id: i64) -> crate::signatures::ItemChange<crate::signatures::Template>;

    /// Send Later (design/mockups/send-later-snooze.html D4): saves `draft`
    /// in Drafts with its time (`X-WeMailIt-Send-At`) and schedules it for
    /// `send_at` (Unix seconds; at least 2 minutes and at most a year ahead,
    /// D14). `time_zone` is only shown; `host_scope` is the host's own note
    /// (opaque, see [`crate::later`]). Scheduling a draft again changes its
    /// item; one that May Have Been Sent only with `may_send_twice` (the
    /// person confirmed it may go out twice). At most
    /// [`crate::later::MAX_WAITING`] listed per person.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::save_draft`]; [`ErrorCode::InvalidInput`] for a
    /// time out of range (field `time`), no recipient, or a May Have Been
    /// Sent item without the confirmation (field `may_send_twice`);
    /// [`ErrorCode::TooLarge`] past the limit; [`ErrorCode::NotFound`].
    ScheduleSend => fn schedule_send(account: AccountId, draft_id: Option<String>, draft: Draft, send_at: i64, time_zone: String, host_scope: String, may_send_twice: bool) -> later::ScheduledSaved;

    /// The owner's scheduled messages (Scheduled view, D5): waiting, paused,
    /// being sent and Not Sent, of the accounts this handle sees.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    ScheduledSends => fn scheduled_sends() -> Vec<crate::later::ScheduledSend>;

    /// Pauses scheduled message `id` while it is edited (D6).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] (also for another owner's id),
    /// [`ErrorCode::Busy`] while it is being sent.
    PauseScheduled => fn pause_scheduled(id: i64) -> crate::later::ScheduledSend;

    /// Change Time for scheduled message `id` (D29), or Undo of Keep As
    /// Draft: paused first (never sent at the old time meanwhile), then its
    /// copy is saved again with the new time. Resumes one Held For Your
    /// Check. One that May Have Been Sent only with `may_send_twice`.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::schedule_send`]; [`ErrorCode::Busy`] while sending.
    RescheduleSend => fn reschedule_send(id: i64, send_at: i64, time_zone: String, host_scope: String, may_send_twice: bool) -> crate::later::ScheduledSend;

    /// Keep As Draft (D7): never sent; the copy stays in Drafts.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::Busy`] while sending.
    KeepScheduledAsDraft => fn keep_scheduled_as_draft(id: i64) -> crate::later::ScheduledSend;

    /// Send Now (D18): sends scheduled message `id` at once (claimed first:
    /// at most once), also one Held For Your Check or Not Sent; one that May
    /// Have Been Sent only with `may_send_twice`. `budget`: the person's
    /// sending limits, checked with the copy's recipients (over them: Not
    /// Sent, `limits`).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::Busy`] while another send has
    /// it, [`ErrorCode::InvalidInput`] (field `may_send_twice`). A send that
    /// fails is reported in the item, not as an error.
    SendScheduledNow => fn send_scheduled_now(id: i64, may_send_twice: bool, budget: Option<crate::later::SendBudget>) -> crate::later::ScheduledRun;

    /// For the host's worker: sends scheduled message `id` if it is due,
    /// unless `check` holds it (D8, D31, D32, and Held For Your Check).
    /// Claimed first: at most once. `budget`: the person's sending limits,
    /// checked with the copy's recipients (over them: tried again later).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    RunScheduledSend => fn run_scheduled_send(id: i64, check: crate::later::HostCheck, checks: Option<crate::later::SendChecks>) -> crate::later::ScheduledRun;

    /// Holds For Your Check every waiting (or paused) scheduled message of
    /// the owner (the host calls it when the person's sign-in or saved
    /// mailbox password changes): never sent by itself until the person
    /// looks at it. How many were held.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    HoldScheduledForCheck => fn hold_scheduled_for_check() -> usize;

    /// Resume All: puts the owner's messages Held For Your Check (of the
    /// accounts this handle sees) back on the schedule at their times, kept
    /// with `host_scope`. A time already past is then sent or reported as
    /// late, as for any waiting message.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    ResumeHeldScheduled => fn resume_held_scheduled(host_scope: String) -> Vec<crate::later::ScheduledSend>;

    /// For the host's worker: ends the claim of scheduled message `id` left
    /// by a sender that stopped ([`Engine::stale_scheduled`]): waiting again
    /// only when nothing was handed to the mail server.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::Internal`].
    ReleaseStaleSend => fn release_stale_send(id: i64) -> bool;

    /// The account's Snoozed folder (D19), and one named Snoozed to offer.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`].
    SnoozedFolderOf => fn snoozed_folder(account: AccountId) -> later::SnoozedFolder;

    /// Creates the Snoozed folder on the mail server or chooses one (D19).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::InvalidInput`] for a folder
    /// that cannot hold snoozed mail, server errors when creating.
    SetSnoozedFolder => fn set_snoozed_folder(account: AccountId, choice: crate::later::SnoozedFolderChoice) -> later::SnoozedFolder;

    /// Snoozes the selected mail of one folder until `wake_at` (D19 to D27):
    /// moved to the Snoozed folder; nothing is deleted.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::move_messages`]; [`ErrorCode::InvalidInput`] for a
    /// folder Snooze is not offered in (field `folder`), no Snoozed folder
    /// yet (field `snoozed_folder`) or a time out of range (field `time`).
    SnoozeMessages => fn snooze_messages(selection: ActionSelection, wake_at: i64, time_zone: String, host_scope: String) -> crate::later::SnoozeReport;

    /// The owner's snoozed conversations, and those back this week.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    SnoozedItems => fn snoozed_items() -> Vec<crate::later::SnoozedItem>;

    /// Change Time for snooze `id` (D29).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::InvalidInput`] (field `time`).
    ChangeSnoozeTime => fn change_snooze_time(id: i64, wake_at: i64, time_zone: String) -> crate::later::SnoozedItem;

    /// Wake Now (D29).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`], [`ErrorCode::Busy`], server errors.
    WakeSnoozed => fn wake_snoozed(id: i64) -> crate::later::WakeReport;

    /// For the host's worker: wakes snooze `id` if its time came (D24).
    ///
    /// # Errors
    ///
    /// Server errors (the snooze is tried again later).
    RunSnoozeWake => fn run_snooze_wake(id: i64) -> Option<crate::later::WakeReport>;

    /// For the host's worker: wakes early the snoozes that got a new reply
    /// from someone else (D25).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Internal`] if the store fails.
    WakeForReplies => fn wake_for_replies() -> Vec<crate::later::WakeReport>;
    /// Moves the selected messages to `target` on the server: with `MOVE` when
    /// the server has it, otherwise `UID COPY`, `UID STORE +FLAGS.SILENT
    /// (\Deleted)` and `UID EXPUNGE` (UIDPLUS) on exactly these messages. A
    /// server with neither is refused before anything changes (a plain `EXPUNGE`
    /// could remove messages other clients marked deleted). Moving into or out of
    /// Junk also sets `$Junk` / `$NotJunk` where the folder allows keywords.
    ///
    /// Locally, the messages leave the folder once the server confirms; when the
    /// server reports their new UIDs (`COPYUID`) they appear in the target at
    /// once, otherwise with the target's next sync. Nothing is ever deleted
    /// permanently; moving to the folder the messages are in (Trash to Trash) is
    /// refused.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::set_flags`]; [`ErrorCode::InvalidInput`] also for a
    /// target that is missing ("no Archive folder"), cannot hold messages, is
    /// the source folder or belongs to another account; [`ErrorCode::NotFound`]
    /// for an unknown target folder; [`ErrorCode::Refused`] also for a server
    /// without `MOVE` and `UIDPLUS`.
    MoveMessages => fn move_messages(selection: ActionSelection, target: MoveTarget) -> ActionReport;

    /// [`OwnerHandle::move_messages`] to the account's Archive folder.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::move_messages`] (`InvalidInput` when the account has no
    /// Archive folder).
    Archive => fn archive(selection: ActionSelection) -> ActionReport;

    /// [`OwnerHandle::move_messages`] to the account's Trash folder: "Delete".
    /// Nothing is deleted permanently, and from Trash this is refused.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::move_messages`].
    MoveToTrash => fn move_to_trash(selection: ActionSelection) -> ActionReport;

    /// [`OwnerHandle::move_messages`] to the account's Junk folder, setting
    /// `$Junk` (and clearing `$NotJunk`) where allowed.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::move_messages`].
    MarkJunk => fn mark_junk(selection: ActionSelection) -> ActionReport;

    /// Moves messages from the Junk folder back to the Inbox, setting `$NotJunk`
    /// (and clearing `$Junk`) where allowed.
    ///
    /// # Errors
    ///
    /// As [`OwnerHandle::move_messages`]; [`ErrorCode::InvalidInput`] when the
    /// folder is not the Junk folder.
    MarkNotJunk => fn mark_not_junk(selection: ActionSelection) -> ActionReport;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An operation that panics while it holds the writer (here with a
    /// transaction left open) does not stop every later one: the lock is
    /// taken back and the half-done work rolled back.
    #[tokio::test]
    async fn the_store_is_used_again_after_a_panic_holding_it() {
        let db = Db::new(StoreLocation::InMemory);
        db.call(|_| Ok(())).await.unwrap();
        let failed = db
            .call(|s| -> Result<()> {
                s.begin_and_leave_open_for_tests()?;
                panic!("a fault while writing");
            })
            .await;
        assert!(failed.is_err());
        assert!(db.store.is_poisoned());
        let (idle, half_done) = db.call(|s| s.idle_and_half_done_for_tests()).await.unwrap();
        assert!(idle, "the open transaction was rolled back");
        assert!(!half_done, "its work is undone");
        assert!(!db.store.is_poisoned());
        db.call(|s| s.store_id()).await.unwrap();
    }

    /// The engine's store on a PostgreSQL test schema (`None`: skipped).
    #[cfg(feature = "postgres")]
    fn postgres_db(label: &str) -> Option<(wemailit_sql::testing::TestDb, Db)> {
        let t = wemailit_sql::testing::TestDb::or_skip(label)?;
        let db = Db::new(StoreLocation::Postgres(t.config()));
        Some((t, db))
    }

    /// Security review A-L3: on PostgreSQL a panic while holding the writer
    /// drops its database session; the next call connects again.
    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn on_postgres_a_panic_holding_the_store_replaces_its_session() {
        let Some((_t, db)) = postgres_db("pgpanicsession") else {
            return;
        };
        let before = db.call(|s| s.session_id_for_tests()).await.unwrap();
        let failed = db
            .call(|s| -> Result<()> {
                s.begin_and_leave_open_for_tests()?;
                panic!("a fault while writing");
            })
            .await;
        assert!(failed.is_err());
        let after = db.call(|s| s.session_id_for_tests()).await.unwrap();
        assert_ne!(before, after, "a new session");
        let (idle, half_done) = db.call(|s| s.idle_and_half_done_for_tests()).await.unwrap();
        assert!(idle);
        assert!(!half_done, "the open transaction ended with its session");
    }

    /// Security review A-M2: on PostgreSQL a call waits for its turn on the
    /// writer as a future, at most `STORE_TURN_WAIT`, then fails as busy
    /// (instead of a blocking thread waiting on the store for as long as it
    /// is held); SQLite has no such gate.
    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn on_postgres_a_call_waits_a_bounded_time_for_the_store() {
        let Some((_t, db)) = postgres_db("pgcallgate") else {
            return;
        };
        db.call(|_| Ok(())).await.unwrap();
        let held = db.gate.clone().unwrap().acquire_owned().await.unwrap();
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let err = db.call(|_| Ok(())).await.unwrap_err();
        assert!(matches!(err, Error::Busy(_)), "{err:?}");
        assert!(started.elapsed() >= STORE_TURN_WAIT);
        tokio::time::resume();
        drop(held);
        db.call(|_| Ok(())).await.unwrap();
        assert!(Db::new(StoreLocation::File("x".into())).gate.is_none());
    }

    /// Code review L2: during the back-off after a failed open, calls fail
    /// at once with the error the open gave (a lasting one stays visible),
    /// readers included; afterwards the next call tries again.
    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn on_postgres_the_open_back_off_keeps_the_error() {
        let Some((t, db)) = postgres_db("pgbackoff") else {
            return;
        };
        wemailit_sql::testing::off_runtime(|| {
            t.connect()
                .unwrap()
                .batch("CREATE TABLE server_settings (id INT)")
                .unwrap();
        });
        let first = db.call(|_| Ok(())).await.unwrap_err().to_string();
        assert!(first.contains("server's own data"), "{first}");
        let started = std::time::Instant::now();
        let again = db.call(|_| Ok(())).await.unwrap_err().to_string();
        assert!(started.elapsed() < CONNECT_BACKOFF, "at once");
        assert!(again.contains("a moment ago"), "{again}");
        assert!(again.contains("server's own data"), "{again}");
        let readers = db.readers.clone().unwrap();
        let reader = tokio::task::spawn_blocking(move || {
            open_with_backoff(&readers.retry_at, true, || {
                panic!("a reader must not connect during the back-off")
            })
            .err()
            .unwrap()
            .to_string()
        })
        .await
        .unwrap();
        assert!(reader.contains("server's own data"), "{reader}");
        wemailit_sql::testing::off_runtime(|| {
            t.connect()
                .unwrap()
                .batch("DROP TABLE server_settings")
                .unwrap();
        });
        tokio::time::sleep(CONNECT_BACKOFF).await;
        db.call(|_| Ok(())).await.unwrap();
    }

    /// Apply To Mail Already Here: one run per owner, and at most
    /// `SCANS_ENGINE_WIDE` in the engine; each refusal is busy, and a claim
    /// dropped frees its place.
    #[test]
    fn filter_apply_claims_are_one_per_owner_and_few_in_all() {
        let engine = Engine::new();
        let owner = |n: usize| OwnerId::new(format!("owner-{n}")).unwrap();
        let first = FilterApplyClaim::take(&engine.inner, &owner(0)).unwrap();
        assert!(matches!(
            FilterApplyClaim::take(&engine.inner, &owner(0)),
            Err(Error::Busy(_))
        ));
        let mut held = vec![first];
        for n in 1..crate::filter_apply::SCANS_ENGINE_WIDE {
            held.push(FilterApplyClaim::take(&engine.inner, &owner(n)).unwrap());
        }
        let n = crate::filter_apply::SCANS_ENGINE_WIDE;
        assert!(matches!(
            FilterApplyClaim::take(&engine.inner, &owner(n)),
            Err(Error::Busy(_))
        ));
        held.remove(0);
        FilterApplyClaim::take(&engine.inner, &owner(n)).unwrap();
        FilterApplyClaim::take(&engine.inner, &owner(0)).unwrap();
    }

    #[test]
    fn version_matches_crate_version() {
        let engine = Engine::new();
        assert_eq!(engine.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(engine.info().name, "WeMailIt");
        assert!(engine.policy().is_server(), "secure by default");
    }

    /// The change marker starts at a random base (not the start time), the
    /// same for the engine's whole life; another engine starts elsewhere.
    #[tokio::test]
    async fn the_change_marker_starts_at_a_random_base_and_stays() {
        let engine = Engine::new();
        let handle = engine.for_owner(OwnerId::local());
        let first = handle.change_marker().await.unwrap();
        assert_eq!(first, engine.inner.changes_base);
        assert!(first < 1 << 62);
        assert_eq!(handle.change_marker().await.unwrap(), first);
        let other = Engine::new().for_owner(OwnerId::local());
        assert_ne!(other.change_marker().await.unwrap(), first);
        // Not a time: far from now in microseconds since 1970 (about 2^50).
        let micros = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        assert!(u128::from(first).abs_diff(micros) > 1_000_000_000 || first == 0);
    }

    #[tokio::test]
    async fn ephemeral_engine_starts_empty() {
        let handle = Engine::new().for_owner(OwnerId::local());
        assert_eq!(handle.accounts().await.unwrap(), Vec::<Account>::new());
        let err = handle.list_folders(AccountId(1)).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.message, "The account was not found.");
    }

    /// The store identifier is stable for one store, the same through every
    /// owner handle, and different for another store.
    #[tokio::test]
    async fn store_id_identifies_the_store() {
        let engine = Engine::new();
        let id = engine.store_id().unwrap();
        assert_eq!(id.len(), 32);
        assert_eq!(engine.store_id().unwrap(), id);
        assert_eq!(engine.clone().store_id().unwrap(), id);
        assert_eq!(engine.for_owner(OwnerId::local()).store_id().unwrap(), id);
        let bob = OwnerId::new("user:bob").unwrap();
        assert_eq!(engine.for_owner(bob).store_id().unwrap(), id);
        // Accounts work as before alongside it.
        assert_eq!(
            engine
                .for_owner(OwnerId::local())
                .accounts()
                .await
                .unwrap()
                .len(),
            0
        );
        assert_ne!(Engine::new().store_id().unwrap(), id);
    }

    #[tokio::test]
    async fn rejects_plaintext_transport() {
        let engine = Engine::new();
        let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
        config.imap.security = crate::TransportSecurity::None;
        let scope = engine.scope(OwnerId::local());
        let err = scope
            .add_account(config.clone(), Secret::from("pw"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Insecure(_)), "{err:?}");
        let err = engine
            .for_owner(OwnerId::local())
            .add_account(config, Secret::from("pw"))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }

    #[tokio::test]
    async fn persistent_store_survives_reopen_and_reads_use_read_only_connections() {
        let dir = std::env::temp_dir().join(format!("wemailit-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.sqlite3");
        let _ = std::fs::remove_file(&path);
        let options = EngineOptions::new(
            StoreLocation::File(path.clone()),
            Arc::new(MemorySecretStore::new()),
        );
        let engine = Engine::open(options.clone()).unwrap();
        assert!(engine.db().has_readers());
        let config = AccountConfig::mailcow("Ada", "ada@example.org", "mail.example.org");
        let stored = config.clone();
        let local = OwnerId::local();
        engine
            .db()
            .call(move |s| s.insert_account(&local, &stored, 10))
            .await
            .unwrap();
        // Reads go to read-only connections; the writer can write.
        assert!(engine.db().read(Store::try_write).await.is_err());
        engine.db().call(|s| s.try_write()).await.unwrap();
        drop(engine);
        let engine = Engine::open(options).unwrap();
        let accounts = engine.for_owner(OwnerId::local()).accounts().await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].config, config);
        let other = engine
            .for_owner(OwnerId::new("user:other").unwrap())
            .accounts()
            .await
            .unwrap();
        assert_eq!(other, []);
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the caller holds for a search lives until the search's store work
    /// has ended, not until the caller stops waiting; a cancelled search stops
    /// there and answers no results.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_keeps_what_it_holds_until_its_store_work_ends() {
        let owner = OwnerId::new("user:search-gate").unwrap();
        let handle = Engine::new().for_owner(owner.clone());
        let (started, resume) = search_gate::install(&owner);
        let token = Arc::new(());
        let query = SearchQuery::new("harbour");
        query.control.hold(token.clone());
        let control = query.control.clone();
        let task = tokio::spawn({
            let handle = handle.clone();
            async move { handle.search(query).await }
        });
        // The store work has started (and is paused): the caller gives up.
        tokio::task::spawn_blocking(move || started.recv().unwrap())
            .await
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        control.cancel();
        assert_eq!(
            Arc::strong_count(&token),
            2,
            "the store work still runs, so it still holds the token"
        );
        resume.send(()).unwrap();
        let ended = async {
            while Arc::strong_count(&token) > 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .expect("the token is dropped when the store work ends");
    }

    #[tokio::test]
    async fn search_text_and_paging_are_bounded() {
        let handle = Engine::new().for_owner(OwnerId::local());
        let page = handle.search(SearchQuery::new("   ")).await.unwrap();
        assert_eq!((page.items.len(), page.total), (0, 0));
        let page = handle.search(SearchQuery::new("- \" *")).await.unwrap();
        assert_eq!(page.total, 0);
        let limits = EngineLimits::default();
        for text in [
            "x".repeat(limits.max_search_chars + 1),
            "x ".repeat(limits.max_search_words + 1),
        ] {
            let err = handle.search(SearchQuery::new(text)).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(err.field, Some("search.text"));
        }
        let page = handle
            .search(SearchQuery {
                paging: Paging {
                    offset: 0,
                    limit: 10_000,
                },
                ..SearchQuery::new("x")
            })
            .await
            .unwrap();
        assert_eq!(page.paging.limit, limits.max_search_results);
        let page = handle
            .search(SearchQuery {
                paging: Paging {
                    offset: 0,
                    limit: 0,
                },
                ..SearchQuery::new("x")
            })
            .await
            .unwrap();
        assert_eq!(page.paging.limit, 1);
        // No page reaches past the first 1,000 results (search.html D17).
        let page = handle
            .search(SearchQuery {
                paging: Paging {
                    offset: 950,
                    limit: 100,
                },
                ..SearchQuery::new("x")
            })
            .await
            .unwrap();
        assert_eq!((page.paging.offset, page.paging.limit), (950, 50));
        let err = handle
            .search(SearchQuery {
                paging: Paging {
                    offset: crate::model::SEARCH_MAX_RESULTS,
                    limit: 10,
                },
                ..SearchQuery::new("x")
            })
            .await
            .unwrap_err();
        assert_eq!(err.field, Some("search.offset"));
    }

    /// Filters are checked before the store is asked: bounded texts without
    /// control characters, a range in order, bounded lists (D7, D25). Blank
    /// words with a filter search; blank words without one find nothing.
    #[tokio::test]
    async fn search_filters_are_bounded() {
        use crate::model::{KeywordFilter, SearchFilters};
        let handle = Engine::new().for_owner(OwnerId::local());
        let limits = EngineLimits::default();
        let with = |filters: SearchFilters| SearchQuery {
            filters,
            ..SearchQuery::new("")
        };
        let cases: Vec<(SearchFilters, &str)> = vec![
            (
                SearchFilters {
                    from: Some("x".repeat(limits.max_search_chars + 1)),
                    ..SearchFilters::default()
                },
                "search.from",
            ),
            (
                SearchFilters {
                    sent_to: Some("a\r\nb".into()),
                    ..SearchFilters::default()
                },
                "search.sent_to",
            ),
            (
                SearchFilters {
                    subject: Some("w ".repeat(limits.max_search_words + 1)),
                    ..SearchFilters::default()
                },
                "search.subject",
            ),
            (
                SearchFilters {
                    after: Some(20),
                    before: Some(10),
                    ..SearchFilters::default()
                },
                "search.after",
            ),
            (
                SearchFilters {
                    keywords: Some(KeywordFilter::AnyOf(vec!["k".into(); 101])),
                    ..SearchFilters::default()
                },
                "search.keywords",
            ),
            (
                SearchFilters {
                    keywords: Some(KeywordFilter::AnyOf(vec![String::new()])),
                    ..SearchFilters::default()
                },
                "search.keywords",
            ),
            (
                SearchFilters {
                    folders: (1..=51).map(FolderId).collect(),
                    ..SearchFilters::default()
                },
                "search.folders",
            ),
        ];
        for (filters, field) in cases {
            let err = handle.search(with(filters)).await.unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput, "{field}");
            assert_eq!(err.field, Some(field));
        }
        // A blank filter text is no filter: still nothing to search for.
        let page = handle
            .search(with(SearchFilters {
                from: Some("   ".into()),
                ..SearchFilters::default()
            }))
            .await
            .unwrap();
        assert_eq!(page.total, 0);
        // A folder that is not the owner's is "not found".
        let err = handle
            .search(with(SearchFilters {
                folders: vec![FolderId(424_242)],
                ..SearchFilters::default()
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn invalid_limits_are_refused() {
        let options = |limits: EngineLimits| EngineOptions {
            limits,
            ..EngineOptions::new(StoreLocation::InMemory, Arc::new(MemorySecretStore::new()))
        };
        let limits = EngineLimits {
            max_body_size: MAX_RESPONSE + 1,
            ..EngineLimits::default()
        };
        assert!(matches!(
            Engine::open(options(limits)),
            Err(Error::InvalidConfig {
                field: "limits.max_body_size",
                ..
            })
        ));
        let bad: [fn(&mut EngineLimits); 56] = [
            |l| l.apply_scan_time = Duration::ZERO,
            |l| l.apply_scan_time = Duration::from_hours(2),
            |l| l.html_worker_memory = l.min_html_worker_memory() - 1,
            |l| l.html_worker_memory = 64 * 1024 * 1024,
            |l| l.html_worker_memory = EngineLimits::MAX_HTML_WORKER_MEMORY + 1,
            |l| l.max_html_tree_steps = 0,
            |l| l.max_html_tree_steps = 1_000_000_001,
            |l| l.max_html_parse_errors = 0,
            |l| l.max_html_parse_errors = 10_000_001,
            |l| l.max_html_size = 0,
            |l| l.max_html_size = 16 * 1024 * 1024 + 1,
            |l| l.max_html_elements = 0,
            |l| l.max_html_elements = 1_000_001,
            |l| l.max_html_depth = 0,
            |l| l.max_html_depth = 513,
            |l| l.max_html_image_size = 0,
            |l| l.max_html_images_total = 0,
            |l| l.max_html_images_total = l.max_html_image_size - 1,
            |l| l.html_time_budget = Duration::ZERO,
            |l| l.max_html_renders = 0,
            |l| l.max_html_renders = EngineLimits::MAX_CONCURRENCY + 1,
            |l| l.max_html_renders_per_owner = 0,
            |l| l.max_html_renders_per_owner = l.max_html_renders + 1,
            |l| l.max_html_renders_per_owner = l.max_html_renders / 2 + 1,
            |l| l.max_html_attributes = 0,
            |l| l.max_html_attributes = 8_000_001,
            |l| l.max_html_element_attributes = 0,
            |l| l.max_html_element_attributes = 10_001,
            |l| l.html_attribute_bytes_ratio = 0,
            |l| l.html_attribute_bytes_ratio = 17,
            |l| l.html_render_burst = 0,
            |l| l.html_render_burst = 10_001,
            |l| l.html_render_interval = Duration::ZERO,
            |l| l.max_attachment_download_size = 0,
            |l| l.max_attachment_download_size = MAX_RESPONSE + 1,
            |l| l.max_body_fetches_per_account = 0,
            |l| l.sync_timeout = l.sync_budget / 2,
            |l| l.max_accounts_per_owner = 0,
            |l| l.max_messages_per_account = 0,
            |l| l.max_dav_bytes_per_account = 0,
            |l| l.max_dav_items_per_account = 0,
            |l| l.max_dav_bytes_per_owner = 0,
            |l| l.max_dav_items_per_owner = 0,
            |l| l.max_connections = 0,
            |l| l.max_connections_per_owner = 0,
            |l| l.max_connections_per_owner = l.max_connections + 1,
            |l| l.connection_wait = Duration::ZERO,
            |l| l.account_checks_per_owner = 0,
            |l| l.account_check_interval = Duration::ZERO,
            |l| l.send_key_retention = Duration::ZERO,
            |l| l.max_search_chars = 0,
            |l| l.max_search_chars = EngineLimits::MAX_SEARCH_CHARS + 1,
            |l| l.max_search_words = 0,
            |l| l.max_search_results = 0,
            |l| l.max_search_results = Paging::MAX_LIMIT + 1,
            |l| l.search_timeout = Duration::ZERO,
        ];
        for change in bad {
            let mut limits = EngineLimits::default();
            change(&mut limits);
            assert!(Engine::open(options(limits.clone())).is_err(), "{limits:?}");
        }
        assert!(Engine::open(options(EngineLimits::default())).is_ok());
        // A single display slot may be one person's.
        let one_slot = EngineLimits {
            max_html_renders: 1,
            max_html_renders_per_owner: 1,
            ..EngineLimits::default()
        };
        assert!(Engine::open(options(one_slot)).is_ok());
    }

    #[test]
    fn display_sanitisations_are_counted_per_owner() {
        let map = Arc::new(Mutex::new(HashMap::new()));
        let (ada, bea) = (OwnerId::new("ada").unwrap(), OwnerId::new("bea").unwrap());
        let one = HtmlRunning::claim(&map, &ada, 2).unwrap();
        let two = HtmlRunning::claim(&map, &ada, 2).unwrap();
        assert!(HtmlRunning::claim(&map, &ada, 2).is_none());
        // Another owner has their own count.
        let other = HtmlRunning::claim(&map, &bea, 2).unwrap();
        drop(one);
        let three = HtmlRunning::claim(&map, &ada, 2).unwrap();
        drop((two, three, other));
        assert!(map.lock().unwrap().is_empty(), "nothing is kept when idle");
    }

    #[test]
    fn idempotency_keys_are_validated() {
        assert_eq!(
            IdempotencyKey::new("0b6f2c1e-7d3a-4c2e-9a51-3f0e8d1c2b4a")
                .unwrap()
                .as_str(),
            "0b6f2c1e-7d3a-4c2e-9a51-3f0e8d1c2b4a"
        );
        for bad in ["", "a b", "a/b", "ü", &"k".repeat(129)] {
            assert!(IdempotencyKey::new(bad).is_err(), "accepted {bad:?}");
        }
        assert!(IdempotencyKey::new("k".repeat(128)).is_ok());
    }

    #[test]
    fn stored_sent_copies_round_trip() {
        for copy in [
            SentCopy::Saved {
                folder_id: FolderId(3),
                message_id: Some(MessageId(9)),
            },
            SentCopy::NoSentFolder,
            SentCopy::Failed {
                error: MailError::new(ErrorCode::ServerRejected, "x"),
            },
        ] {
            let stored = StoredSentCopy::from_copy(&copy).unwrap();
            let json = serde_json::to_string(&stored).unwrap();
            let back: StoredSentCopy = serde_json::from_str(&json).unwrap();
            assert_eq!(back.into_copy(), copy);
        }
        assert!(StoredSentCopy::from_copy(&SentCopy::Unknown).is_none());
    }

    #[test]
    fn rate_limiter_refills_and_forgets_full_buckets() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(2, Duration::from_mins(1));
        let alice = OwnerId::new("user:alice").unwrap();
        let bob = OwnerId::new("user:bob").unwrap();
        assert!(limiter.try_take(&alice, start));
        assert!(limiter.try_take(&alice, start));
        assert!(!limiter.try_take(&alice, start), "burst used up");
        // Others are not affected.
        assert!(limiter.try_take(&bob, start));
        let later = start + Duration::from_secs(59);
        assert!(!limiter.try_take(&alice, later));
        let later = start + Duration::from_mins(1);
        assert!(limiter.try_take(&alice, later), "one refilled");
        assert!(!limiter.try_take(&alice, later));
        // Long idle: both buckets are full again and forgotten (only the caller's
        // fresh bucket remains).
        let much_later = start + Duration::from_hours(1);
        assert!(limiter.try_take(&alice, much_later));
        assert_eq!(limiter.tracked(), 1);
    }

    /// A cost found out afterwards (a timed-out display) takes more of the
    /// owner's tokens, down to none, and they come back at the usual rate.
    #[test]
    fn rate_limiter_charges_a_late_cost() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(10, Duration::from_secs(1));
        let alice = OwnerId::new("user:alice").unwrap();
        let bob = OwnerId::new("user:bob").unwrap();
        assert!(limiter.try_take(&alice, start));
        limiter.charge(&alice, TIMED_OUT_RENDER_COST - 1, start);
        assert!(!limiter.try_take(&alice, start), "the time-out used it all");
        assert!(limiter.try_take(&bob, start), "others are not affected");
        // More than is left: down to none, not below.
        limiter.charge(&bob, 100, start);
        assert!(!limiter.try_take(&bob, start));
        let later = start + Duration::from_secs(1);
        assert!(limiter.try_take(&bob, later), "refilled from none");
        assert!(limiter.try_take(&alice, later));
        assert!(!limiter.try_take(&alice, later));
    }

    /// The worker's memory minimum follows the HTML limits, and the default
    /// meets it.
    #[test]
    fn the_worker_memory_minimum_follows_the_html_limits() {
        const MIB: u64 = 1024 * 1024;
        let d = EngineLimits::default();
        assert_eq!(d.min_html_worker_memory(), 250 * MIB);
        assert_eq!(d.html_worker_memory, 256 * MIB);
        assert!(d.html_worker_memory >= d.min_html_worker_memory());
        let largest = EngineLimits {
            max_html_size: 16 * 1024 * 1024,
            max_html_image_size: 64 * 1024 * 1024,
            max_html_images_total: 64 * 1024 * 1024,
            ..EngineLimits::default()
        };
        assert_eq!(
            largest.min_html_worker_memory(),
            (128 + 36 * 16 + 10 * 64) * MIB
        );
        let options = |limits: EngineLimits| EngineOptions {
            limits,
            ..EngineOptions::new(StoreLocation::InMemory, Arc::new(MemorySecretStore::new()))
        };
        let mut l = largest.clone();
        l.html_worker_memory = l.min_html_worker_memory();
        assert!(Engine::open(options(l.clone())).is_ok());
        l.html_worker_memory -= 1;
        let err = Engine::open(options(l)).unwrap_err().to_string();
        assert!(err.contains("html_worker_memory"), "{err}");
    }

    /// The engine's futures must be `Send`: the server runs them on a
    /// multi-threaded runtime.
    #[test]
    fn engine_futures_are_send() {
        fn assert_send<T: Send>(_: &T) {}
        let handle = Engine::new().for_owner(OwnerId::local());
        assert_send(&handle.sync_account(AccountId(1)));
        assert_send(&handle.sync_folder(FolderId(1)));
        assert_send(&handle.fetch_body(MessageId(1)));
        assert_send(&handle.fetch_attachment(MessageId(1), 0));
        assert_send(&handle.search(SearchQuery::new("x")));
        assert_send(&handle.remove_account(AccountId(1)));
        assert_send(&handle.send_message(AccountId(1), Draft::default(), None));
        assert_send(&handle.set_password(AccountId(1), Secret::from("x")));
        assert_send(&handle.add_account(
            AccountConfig::mailcow("A", "a@example.org", "mail.example.org"),
            Secret::from("x"),
        ));
    }
}
