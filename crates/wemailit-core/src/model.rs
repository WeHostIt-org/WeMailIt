//! Data types returned by the engine's mail API.
//!
//! All of them are plain data and `Serialize`, so the HTTP API and Tauri commands can
//! pass them through unchanged. None of them carries a secret.

use serde::{Deserialize, Serialize};

use crate::config::AccountConfig;
use crate::error::MailError;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(
    /// Local id of an account.
    AccountId
);
id_type!(
    /// Local id of a folder (IMAP mailbox).
    FolderId
);
id_type!(
    /// Local id of one stored copy of a message (one UID in one folder). Not the
    /// `Message-ID` header.
    MessageId
);
id_type!(
    /// Local id of a conversation (thread).
    ConversationId
);
id_type!(
    /// Local id of a stored calendar or address book ([`crate::dav`]).
    DavCollectionId
);
id_type!(
    /// Local id of a stored calendar or contacts item ([`crate::dav`]).
    DavItemId
);
id_type!(
    /// Local id of one event of a stored calendar item in the calendar index
    /// ([`crate::calendar`]): the series, or one changed occurrence. A new
    /// copy of the item from the server gives its events new ids.
    CalendarEventId
);

/// A configured account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    /// Local id.
    pub id: AccountId,
    /// Connection settings (no credentials).
    pub config: AccountConfig,
}

/// What the last sync (or check) of an account found, as a host records it with
/// [`OwnerHandle::record_sync_outcome`](crate::OwnerHandle::record_sync_outcome).
/// Kept in the store, so it survives a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOutcome {
    /// It worked.
    Connected,
    /// The mail server refused the saved password (or none is saved).
    PasswordNeeded,
    /// The mail server could not be reached or did not answer.
    CannotConnect,
}

impl SyncOutcome {
    /// Stable name, for storage.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::PasswordNeeded => "password_needed",
            Self::CannotConnect => "cannot_connect",
        }
    }

    /// The outcome named `name` ([`SyncOutcome::as_str`]).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "connected" => Some(Self::Connected),
            "password_needed" => Some(Self::PasswordNeeded),
            "cannot_connect" => Some(Self::CannotConnect),
            _ => None,
        }
    }
}

/// A recorded [`SyncOutcome`] with when it was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RecordedSyncOutcome {
    /// What was found.
    pub outcome: SyncOutcome,
    /// When it was recorded (Unix seconds).
    pub at: i64,
}

/// The special purpose of a folder (RFC 6154 SPECIAL-USE, or `INBOX`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderRole {
    /// The inbox.
    Inbox,
    /// Sent messages.
    Sent,
    /// Drafts.
    Drafts,
    /// Deleted messages.
    Trash,
    /// Spam.
    Junk,
    /// Archive.
    Archive,
    /// Virtual folder with all messages.
    All,
    /// Virtual folder with flagged messages.
    Flagged,
}

impl FolderRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
            Self::Drafts => "drafts",
            Self::Trash => "trash",
            Self::Junk => "junk",
            Self::Archive => "archive",
            Self::All => "all",
            Self::Flagged => "flagged",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "inbox" => Self::Inbox,
            "sent" => Self::Sent,
            "drafts" => Self::Drafts,
            "trash" => Self::Trash,
            "junk" => Self::Junk,
            "archive" => Self::Archive,
            "all" => Self::All,
            "flagged" => Self::Flagged,
            _ => return None,
        })
    }
}

/// A folder as known to the local store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Folder {
    /// Local id.
    pub id: FolderId,
    /// Owning account.
    pub account_id: AccountId,
    /// Full path for display (decoded from IMAP modified UTF-7), e.g. `Archive/2024`.
    pub name: String,
    /// Hierarchy delimiter, e.g. `/` or `.`.
    pub delimiter: Option<String>,
    /// Special purpose, if any.
    pub role: Option<FolderRole>,
    /// Whether the folder can hold messages (`\Noselect` folders cannot).
    pub selectable: bool,
    /// Messages stored locally for this folder.
    pub total_count: u32,
    /// Locally stored messages without the `\Seen` flag.
    pub unread_count: u32,
    /// Unix time of the last completed sync of this folder.
    pub last_synced_at: Option<i64>,
}

/// An email address with optional display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAddress {
    /// Display name, decoded.
    pub name: Option<String>,
    /// The address (`local@domain`).
    pub address: String,
}

/// IMAP flags of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // mirrors the IMAP system flags
pub struct MessageFlags {
    /// `\Seen`.
    pub seen: bool,
    /// `\Answered`.
    pub answered: bool,
    /// `\Flagged`.
    pub flagged: bool,
    /// `\Deleted`.
    pub deleted: bool,
    /// `\Draft`.
    pub draft: bool,
    /// Other flags and keywords, e.g. `$Forwarded`, `$Junk`.
    pub keywords: Vec<String>,
}

impl MessageFlags {
    /// Builds flags from IMAP flag atoms. `\Recent` is ignored (it is session state).
    pub fn from_imap<'a>(flags: impl IntoIterator<Item = &'a str>) -> Self {
        let mut out = Self::default();
        for flag in flags {
            match flag.to_ascii_lowercase().as_str() {
                "\\seen" => out.seen = true,
                "\\answered" => out.answered = true,
                "\\flagged" => out.flagged = true,
                "\\deleted" => out.deleted = true,
                "\\draft" => out.draft = true,
                "\\recent" => {}
                _ => out.keywords.push(flag.to_owned()),
            }
        }
        out.keywords.sort();
        out.keywords.dedup();
        out
    }

    /// Whether the `$Forwarded` keyword is set (keywords compare without case).
    pub fn forwarded(&self) -> bool {
        self.keywords
            .iter()
            .any(|k| k.eq_ignore_ascii_case(FORWARDED_KEYWORD))
    }
}

/// The keyword that marks a message as forwarded (RFC 5788 registry).
pub const FORWARDED_KEYWORD: &str = "$Forwarded";

/// Metadata of one stored message (one UID in one folder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageSummary {
    /// Local id.
    pub id: MessageId,
    /// Owning account.
    pub account_id: AccountId,
    /// Folder holding this copy.
    pub folder_id: FolderId,
    /// Conversation it belongs to.
    pub conversation_id: ConversationId,
    /// IMAP UID within the folder.
    pub uid: u32,
    /// Flags.
    pub flags: MessageFlags,
    /// Unix time from the `Date` header, else the server's internal date.
    pub date: Option<i64>,
    /// Subject, decoded.
    pub subject: Option<String>,
    /// `From` addresses.
    pub from: Vec<EmailAddress>,
    /// `To` addresses.
    pub to: Vec<EmailAddress>,
    /// `Cc` addresses.
    pub cc: Vec<EmailAddress>,
    /// `Message-ID` header without angle brackets.
    pub message_id_header: Option<String>,
    /// `In-Reply-To` ids without angle brackets.
    pub in_reply_to: Vec<String>,
    /// `References` ids without angle brackets, oldest first.
    pub references: Vec<String>,
    /// Size in bytes (`RFC822.SIZE`).
    pub size: u32,
    /// Whether the message has attachments (from `BODYSTRUCTURE`).
    pub has_attachments: bool,
    /// Start of the text body, for previews.
    pub snippet: Option<String>,
    /// Whether the message holds a calendar part (`text/calendar` or
    /// `application/ics`, from `BODYSTRUCTURE`): only such messages can
    /// carry an invitation. `None`: not known (stored before this was
    /// recorded).
    pub has_invitation: Option<bool>,
}

/// One conversation in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct ConversationSummary {
    /// Local id.
    pub id: ConversationId,
    /// Subject of the first message.
    pub subject: Option<String>,
    /// Senders, most recent first, without duplicates (at most 5).
    pub participants: Vec<EmailAddress>,
    /// Messages in the conversation across all folders of the account.
    pub message_count: u32,
    /// Messages without `\Seen`.
    pub unread_count: u32,
    /// Whether any message is flagged.
    pub flagged: bool,
    /// Whether any message has `\Answered` (was replied to).
    pub answered: bool,
    /// Whether any message has the `$Forwarded` keyword.
    pub forwarded: bool,
    /// Whether any message has attachments.
    pub has_attachments: bool,
    /// Date of the newest message (Unix time).
    pub latest_date: Option<i64>,
    /// Snippet of the newest message.
    pub snippet: Option<String>,
    /// The keywords (tags, and other programs' marks) of its messages **in
    /// the listed folder** (for a search or tag result: in the result's
    /// folder), without system flags, sorted, each once (compared without
    /// case). Empty in the Drafts folder.
    pub keywords: Vec<String>,
    /// Only when the listed folder is the account's Drafts folder, where each
    /// row is one draft message (not a conversation): the draft the row
    /// stands for.
    pub draft: Option<DraftEntry>,
}

/// The draft a row of the Drafts folder stands for
/// ([`ConversationSummary::draft`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftEntry {
    /// The draft message (open it with
    /// [`OwnerHandle::open_draft`](crate::OwnerHandle::open_draft)).
    pub message: MessageId,
    /// Its subject.
    pub subject: Option<String>,
    /// Who it is to (at most 5), as the row shows them instead of the sender.
    pub to: Vec<EmailAddress>,
    /// The draft's message was sent, yet the draft is still here: why.
    /// Only for WeMailIt's own drafts.
    pub sent: Option<DraftSentState>,
    /// With [`DraftSentState::KeptHere`]: the copy in Sent failed and the
    /// message as it was sent is kept, so Save To Sent can put it in Sent now
    /// ([`OwnerHandle::save_draft_to_sent`](crate::OwnerHandle::save_draft_to_sent)).
    /// `false` when the copy in Sent was saved and only the draft could not
    /// be removed.
    pub sent_copy_missing: bool,
}

/// Why a draft whose message was sent is still in the Drafts folder
/// ([`DraftEntry::sent`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DraftSentState {
    /// The draft stays as the person's copy ("Sent · Kept Here"): the copy in
    /// Sent was not saved ([`DraftEntry::sent_copy_missing`]), or the mail
    /// server can neither remove nor move the draft.
    KeptHere,
    /// Removing it is still to be done; tried again at the next sync
    /// ("Sent · Removing").
    Removing,
    /// Save To Sent put the message in Sent, but the draft stays because it
    /// changed elsewhere meanwhile ("Sent · Now In Sent"); never retried, and
    /// [`DraftEntry::sent_copy_missing`] is `false`.
    InSent,
}

impl DraftSentState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::KeptHere => "kept_here",
            Self::Removing => "removing",
            Self::InSent => "in_sent",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "kept_here" => Some(Self::KeptHere),
            "removing" => Some(Self::Removing),
            "in_sent" => Some(Self::InSent),
            _ => None,
        }
    }
}

/// Paging parameters. `limit` is capped at [`Paging::MAX_LIMIT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paging {
    /// Number of items to skip.
    pub offset: u32,
    /// Maximum number of items to return.
    pub limit: u32,
}

impl Paging {
    /// Largest accepted page size.
    pub const MAX_LIMIT: u32 = 500;

    /// The first page with `limit` items.
    pub fn first(limit: u32) -> Self {
        Self { offset: 0, limit }
    }
}

impl Default for Paging {
    fn default() -> Self {
        Self::first(50)
    }
}

/// One page of conversations, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConversationPage {
    /// The conversations on this page.
    pub items: Vec<ConversationSummary>,
    /// Total number of conversations with at least one message in the folder.
    pub total: u32,
    /// The paging that produced this page (with the limit actually applied).
    pub paging: Paging,
}

/// A search of the stored mail of one owner (see
/// [`OwnerHandle::search`](crate::OwnerHandle::search)).
///
/// `text` is taken as plain words, never as query syntax: every message must
/// contain every word (in its subject, sender or recipient names and addresses,
/// or its text), the last word also as the start of a longer word. Case and
/// accents are ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// The words to look for. May be empty when a filter is set
    /// ([`SearchFilters::is_set`]): then every message matching the filters.
    pub text: String,
    /// Only this account; `None`: every account of the owner.
    pub account: Option<AccountId>,
    /// Only this folder; `None`: every folder except Junk and Trash (unless
    /// [`include_junk_and_trash`](Self::include_junk_and_trash)). A Junk or
    /// Trash folder is searched when it is given here.
    pub folder: Option<FolderId>,
    /// Conditions besides the words, applied by the store over every match
    /// (before the page is cut). Default: none.
    pub filters: SearchFilters,
    /// Search Junk and Trash too (with no `folder`). Default: no.
    pub include_junk_and_trash: bool,
    /// The order of the results. Default: newest first.
    pub sort: SearchSort,
    /// Which page of results. The limit is capped at
    /// [`EngineLimits::max_search_results`](crate::EngineLimits::max_search_results),
    /// and no page reaches past the first
    /// [`SEARCH_MAX_RESULTS`](crate::SEARCH_MAX_RESULTS) results.
    pub paging: Paging,
    /// Lets the caller stop the search and keep something alive exactly as long
    /// as its store work runs. Default: nothing.
    pub control: SearchControl,
}

impl SearchQuery {
    /// A search for `text` in every account and every folder except Junk and
    /// Trash: the first page of 50.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            account: None,
            folder: None,
            filters: SearchFilters::default(),
            include_junk_and_trash: false,
            sort: SearchSort::Newest,
            paging: Paging::default(),
            control: SearchControl::default(),
        }
    }
}

/// The most results one search reaches: no page goes past the first 1,000
/// conversations (design/mockups/search.html D17, "Show 100 More" up to
/// 1,000). The total is still counted in full.
pub const SEARCH_MAX_RESULTS: u32 = 1_000;

/// The most folders a search's folder filter names
/// ([`SearchFilters::folders`]).
pub const SEARCH_MAX_FILTER_FOLDERS: usize = 50;

/// The most keywords a search's tag filter names
/// ([`SearchFilters::keywords`]).
pub const SEARCH_MAX_KEYWORDS: usize = 100;

/// The most saved searches a person keeps listed (search.html D24).
pub const MAX_SAVED_SEARCHES: usize = 20;

/// Where a saved search looks ([`SavedSearchQuery::scope`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SavedSearchScope {
    /// Every account (the default).
    #[default]
    AllAccounts,
    /// One account ([`SavedSearchQuery::account_id`]).
    Account,
    /// One folder ([`SavedSearchQuery::folder_id`]).
    Folder,
}

/// What a saved search keeps (search.html D24): its words, filters and
/// scope, never results or counts. Stored as JSON (at most 4 KiB) and
/// handed back as it was saved; the screens turn it into a search. Dates
/// are a preset (`last7Days`, `last30Days`, `last12Months`, relative to
/// when it runs) or days (`YYYY-MM-DD`), never a time zone's instant.
// The wire's own flags (one per filter chip), as the screens send them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SavedSearchQuery {
    /// The words.
    pub text: String,
    /// Where it looks.
    pub scope: SavedSearchScope,
    /// The account of an `account` or `folder` scope.
    pub account_id: Option<i64>,
    /// The folder of a `folder` scope.
    pub folder_id: Option<i64>,
    /// Junk and Trash too.
    pub include_junk_and_trash: bool,
    /// From has this text.
    pub from: Option<String>,
    /// To or Cc has this text.
    pub sent_to: Option<String>,
    /// The subject has these words.
    pub subject: Option<String>,
    /// A date preset (`last7Days`, `last30Days`, `last12Months`).
    pub date_preset: Option<String>,
    /// Between: the first day (`YYYY-MM-DD`).
    pub after: Option<String>,
    /// Between: the last day (`YYYY-MM-DD`).
    pub before: Option<String>,
    /// Has an attachment.
    pub has_attachment: bool,
    /// Unread.
    pub unread: bool,
    /// Flagged.
    pub flagged: bool,
    /// Tag keywords (any of them).
    pub tags: Vec<String>,
    /// Folders (any of them).
    pub folders: Vec<i64>,
}

/// Why a saved search was not saved, renamed, removed or restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedSearchRefusal {
    /// No such saved search of the person.
    NotFound,
    /// [`MAX_SAVED_SEARCHES`] are listed already.
    Full,
    /// Too many removed ones are kept as well (they are never deleted, so
    /// each can be put back).
    TooManyRows,
}

/// A saved search after a change, or why there was none.
pub type SavedSearchChange = std::result::Result<SavedSearch, SavedSearchRefusal>;

/// The most rows of saved searches a person has, listed and removed
/// (removed ones are kept for Undo, never deleted).
pub const MAX_SAVED_SEARCH_ROWS: usize = 100;

/// The most characters of a saved search's name.
pub const MAX_SAVED_SEARCH_NAME_CHARS: usize = 60;

/// The most bytes of a saved search's query as stored (JSON).
pub const MAX_SAVED_SEARCH_QUERY_BYTES: usize = 4096;

/// One saved search of a person (search.html D24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedSearch {
    /// Its id.
    pub id: i64,
    /// The name it is listed by (1 to 60 characters).
    pub name: String,
    /// What it searches for.
    pub query: SavedSearchQuery,
    /// When it was saved (Unix seconds).
    pub created_at: i64,
    /// When it was last renamed or changed.
    pub updated_at: i64,
    /// When it was removed (kept for Undo, never deleted), `None` while
    /// listed.
    pub removed_at: Option<i64>,
}

/// The order of search results ([`SearchQuery::sort`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    /// The conversation with the newest matching message first.
    #[default]
    Newest,
    /// The conversation with the oldest newest-matching message first.
    Oldest,
}

/// Keywords (tags) a search's messages must carry or lack
/// ([`SearchFilters::keywords`]). Keywords compare without regard to ASCII
/// case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "keywords")]
pub enum KeywordFilter {
    /// The message carries at least one of these keywords.
    AnyOf(Vec<String>),
    /// The message carries none of these keywords.
    NoneOf(Vec<String>),
}

/// Conditions of a search besides its words ([`SearchQuery::filters`]), each
/// applied to the matching message itself. Text is matched as given, ASCII
/// letters without regard to case, never as a pattern or query syntax.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilters {
    /// A sender's name or address contains this text.
    pub from: Option<String>,
    /// A `To` or `Cc` recipient's name or address contains this text.
    pub sent_to: Option<String>,
    /// The subject contains each of these words (split at whitespace).
    pub subject: Option<String>,
    /// The message's date (else when it was received) is at or after this
    /// time (Unix seconds).
    pub after: Option<i64>,
    /// The message's date (else when it was received) is before this time.
    pub before: Option<i64>,
    /// The message has attachments (the marker the list shows).
    pub has_attachment: bool,
    /// The message is unread.
    pub unread: bool,
    /// The message is flagged.
    pub flagged: bool,
    /// Keywords (tags) it must carry or lack.
    pub keywords: Option<KeywordFilter>,
    /// The message is in one of these folders (of the searched accounts; Junk
    /// and Trash may be named). Empty: no such condition.
    pub folders: Vec<FolderId>,
}

impl SearchFilters {
    /// Whether any condition is set.
    pub fn is_set(&self) -> bool {
        self.from.is_some()
            || self.sent_to.is_some()
            || self.subject.is_some()
            || self.after.is_some()
            || self.before.is_some()
            || self.has_attachment
            || self.unread
            || self.flagged
            || self.keywords.is_some()
            || !self.folders.is_empty()
    }
}

/// How complete and fresh the stored copy of one searched account is
/// ([`SearchPage::accounts`]): a search of the stored mail finds nothing that
/// was not synced, so the screen says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SearchedAccount {
    /// The account.
    pub account_id: AccountId,
    /// Folders searched in this account.
    pub folders: u32,
    /// Of those, folders never synced yet (the first sync still runs, or
    /// failed): their mail is not found.
    pub unsynced_folders: u32,
    /// The oldest last sync among the searched folders that synced (Unix
    /// seconds): the mail searched is at least this fresh.
    pub synced_up_to: Option<i64>,
    /// The newest last sync among them: when the account last synced.
    pub last_synced: Option<i64>,
    /// Messages stored in the searched folders (design/mockups/search.html
    /// D20: "12,400 of about 30,000 messages listed").
    pub stored_messages: u64,
    /// Messages the mail server reported in the searched folders when each
    /// was last opened (`EXISTS`); `None` while no folder was opened since
    /// this was kept. "About": the server's count may have changed since.
    pub server_messages: Option<u64>,
    /// What the host last recorded about syncing it (a refused password, a
    /// server that cannot be reached), if anything.
    pub outcome: Option<RecordedSyncOutcome>,
}

/// Control over a running search ([`SearchQuery::control`]), shared by its
/// clones.
///
/// - [`cancel`](Self::cancel) stops the store query at its next progress check
///   (every few thousand SQLite steps): a caller that gave up (its request was
///   dropped) does not keep a store connection busy until the search timeout.
/// - [`hold`](Self::hold) hands a value to the search, which drops it when its
///   store work has ended, even if the caller stopped waiting earlier: a
///   caller's count of running searches (its slot) then matches the store work
///   that really runs. A value the search never took (it failed before reaching
///   the store) is dropped with the last clone.
#[derive(Clone, Default)]
pub struct SearchControl {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    held: std::sync::Arc<std::sync::Mutex<Option<Box<dyn Send>>>>,
}

impl SearchControl {
    /// Stops the search (see the type docs).
    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether [`cancel`](Self::cancel) was called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Hands `value` to the search (see the type docs); replaces a value given
    /// before.
    pub fn hold(&self, value: impl Send + 'static) {
        *self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(value));
    }

    /// Takes the held value (the search, when its store work starts).
    pub(crate) fn take_held(&self) -> Option<Box<dyn Send>> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// The flag the store's progress handler checks.
    pub(crate) fn flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.cancelled.clone()
    }
}

impl std::fmt::Debug for SearchControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchControl")
            .field("cancelled", &self.is_cancelled())
            .finish_non_exhaustive()
    }
}

/// Two controls are equal when they are clones of each other.
impl PartialEq for SearchControl {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.cancelled, &other.cancelled)
    }
}

impl Eq for SearchControl {}

/// One conversation a search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchResult {
    /// The account it belongs to.
    pub account_id: AccountId,
    /// The folder of the newest matching message.
    pub folder_id: FolderId,
    /// The conversation as a folder listing shows it, over the folders of the
    /// searched scope (Junk and Trash apart from everything else).
    pub conversation: ConversationSummary,
    /// How many of its messages match (at most `conversation.message_count`
    /// when no copy is counted twice; "2 of 5 match").
    pub matched_messages: u32,
    /// How many folders its messages are in (of the same scope as `folder_id`).
    pub folder_count: u32,
}

/// One page of search results, the conversation with the newest matching message
/// first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchPage {
    /// The conversations on this page.
    pub items: Vec<SearchResult>,
    /// All conversations that match.
    pub total: u32,
    /// The paging that produced this page (with the limit actually applied).
    pub paging: Paging,
    /// How complete and fresh each searched account's stored copy is (empty
    /// for lists that are not searches).
    pub accounts: Vec<SearchedAccount>,
}

/// Where the words of a [`ServerSearch`] are looked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerSearchField {
    /// Subject, sender, recipients and the text (IMAP `TEXT`).
    #[default]
    All,
    /// The subject.
    Subject,
    /// The sender.
    From,
    /// The `To` recipients.
    To,
    /// The text of the message, not its header.
    Body,
}

/// A search on the mail server of one account
/// ([`OwnerHandle::search_server`](crate::OwnerHandle::search_server)), for
/// mail that is not (or not yet) downloaded. There is no "has attachment"
/// condition: IMAP search has none, and filtering the results afterwards
/// would leave out matches past the result cap without saying so.
///
/// Its `Debug` leaves the text out (it says only how many characters), so a
/// search can never be logged with what was searched for.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerSearch {
    /// The account whose server is searched.
    pub account: AccountId,
    /// Only this folder of the account (any, Junk and Trash too); `None`:
    /// every folder that can hold messages except Junk and Trash (unless
    /// `include_trash_and_junk`) and the virtual All Mail and Flagged.
    pub folder: Option<FolderId>,
    /// With `folder` `None`: search Junk and Trash too.
    pub include_trash_and_junk: bool,
    /// The words; each must be found (in `field`). At most
    /// [`EngineLimits::max_search_chars`](crate::EngineLimits::max_search_chars)
    /// characters and
    /// [`EngineLimits::max_search_words`](crate::EngineLimits::max_search_words)
    /// words; no control characters. May be empty when another condition is
    /// set.
    pub text: String,
    /// Where the words are looked for.
    pub field: ServerSearchField,
    /// Also: the sender holds this text (IMAP `FROM`). Same limits as `text`.
    pub from: Option<String>,
    /// Also: a `To` or `Cc` recipient holds this text (IMAP `OR TO … CC …`).
    pub sent_to: Option<String>,
    /// Also: the subject holds each of these words (IMAP `SUBJECT`).
    pub subject: Option<String>,
    /// Only messages the server received on or after this day (IMAP `SINCE`,
    /// the server's own time zone).
    pub since: Option<jiff::civil::Date>,
    /// Only messages the server received before this day (IMAP `BEFORE`).
    /// Not earlier than `since` (that is refused as invalid input).
    pub before: Option<jiff::civil::Date>,
    /// Only unread messages.
    pub unread: bool,
    /// Only flagged messages.
    pub flagged: bool,
    /// Most hits returned, newest first; 0 means the default (50), more than
    /// [`SERVER_SEARCH_MAX_RESULTS`](crate::engine::SERVER_SEARCH_MAX_RESULTS)
    /// is lowered to it.
    pub limit: u32,
}

impl ServerSearch {
    /// A search for `text` in every field, in every folder of `account`
    /// except Junk and Trash, for the default number of hits.
    pub fn new(account: AccountId, text: impl Into<String>) -> Self {
        Self {
            account,
            folder: None,
            include_trash_and_junk: false,
            text: text.into(),
            field: ServerSearchField::All,
            from: None,
            sent_to: None,
            subject: None,
            since: None,
            before: None,
            unread: false,
            flagged: false,
            limit: 0,
        }
    }
}

impl std::fmt::Debug for ServerSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerSearch")
            .field("account", &self.account)
            .field("folder", &self.folder)
            .field("include_trash_and_junk", &self.include_trash_and_junk)
            .field("text_chars", &self.text.chars().count())
            .field("field", &self.field)
            .field("from_chars", &self.from.as_ref().map(|t| t.chars().count()))
            .field(
                "sent_to_chars",
                &self.sent_to.as_ref().map(|t| t.chars().count()),
            )
            .field(
                "subject_chars",
                &self.subject.as_ref().map(|t| t.chars().count()),
            )
            .field("since", &self.since)
            .field("before", &self.before)
            .field("unread", &self.unread)
            .field("flagged", &self.flagged)
            .field("limit", &self.limit)
            .finish()
    }
}

/// How the search of one folder went ([`ServerSearchFolder`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ServerFolderOutcome {
    /// Searched; `matched` messages matched (not all of them need be among
    /// the hits).
    Searched {
        /// Messages that matched in this folder.
        matched: u64,
    },
    /// The folder's time ran out (also the search's own time); the folders
    /// after it were not searched.
    TimedOut,
    /// The server refused to open or search the folder.
    Refused,
    /// The server cannot search for this text (`BADCHARSET`: no UTF-8
    /// search).
    NotSupported,
    /// The server answered something unusable or the connection failed; the
    /// folders after it were not searched.
    Failed,
    /// Not searched: the folder cap, the search's time, or an earlier
    /// failure.
    NotSearched,
}

/// One folder of a server search and how its search went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ServerSearchFolder {
    /// The folder.
    pub folder: FolderId,
    /// How it went.
    #[serde(flatten)]
    pub outcome: ServerFolderOutcome,
}

/// One message a server search found. Named by folder, `UIDVALIDITY` and
/// UID; when the message is downloaded (the folder's stored `UIDVALIDITY`
/// is the server's), also by its local ids, so it opens like any other.
/// A message that is not downloaded is not stored by the search: the next
/// sync of the folder stores it as usual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerSearchHit {
    /// The account.
    pub account_id: AccountId,
    /// The folder holding it.
    pub folder_id: FolderId,
    /// The folder's `UIDVALIDITY` on the server when it was searched.
    pub uidvalidity: u32,
    /// Its UID in the folder.
    pub uid: u32,
    /// The local copy, when downloaded.
    pub message: Option<MessageId>,
    /// The local copy's conversation, when downloaded.
    pub conversation: Option<ConversationId>,
    /// When the server received it (`INTERNALDATE`, Unix time): the order of
    /// the hits.
    pub received: Option<i64>,
    /// Unix time from the `Date` header, else when it was received.
    pub date: Option<i64>,
    /// Subject, decoded.
    pub subject: Option<String>,
    /// `From` addresses.
    pub from: Vec<EmailAddress>,
    /// `To` addresses.
    pub to: Vec<EmailAddress>,
    /// Flags as the server reported them during the search.
    pub flags: MessageFlags,
    /// Size in bytes.
    pub size: u32,
    /// Whether it has attachments (from `BODYSTRUCTURE`).
    pub has_attachments: bool,
    /// Start of the text, for a preview.
    pub snippet: Option<String>,
}

/// A server search hit, stored so it opens
/// ([`OwnerHandle::open_server_hit`](crate::OwnerHandle::open_server_hit)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ServerHitOpened {
    /// The stored copy.
    pub message: MessageId,
    /// Its conversation.
    pub conversation: ConversationId,
}

/// What a server search found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerSearchResults {
    /// The hits, newest received first (by the server's received date,
    /// `INTERNALDATE`). Each folder offers its newest matches by UID, the
    /// order they reached the server; mail copied in with an old received
    /// date can have a high UID, so when there are `more`, an older-UID match
    /// left out may have a later received date than a hit.
    pub hits: Vec<ServerSearchHit>,
    /// Messages that matched in the folders searched (each folder's count at
    /// most the messages it holds).
    pub matched: u64,
    /// More messages matched than `hits` holds (the cap, or hits whose
    /// details could not be read in time).
    pub more: bool,
    /// Every folder the search was meant to cover, in the order searched.
    pub folders: Vec<ServerSearchFolder>,
    /// Every folder was searched and `hits` holds every match. When false,
    /// matches are missing (`more`, or a folder not searched) and `hits` are
    /// not necessarily the newest received of the whole account (or folder).
    pub complete: bool,
}

/// A conversation with all its messages, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conversation {
    /// Local id.
    pub id: ConversationId,
    /// Owning account.
    pub account_id: AccountId,
    /// The messages, oldest first. Copies of one message in several folders appear
    /// once per folder.
    pub messages: Vec<MessageSummary>,
}

/// An attachment of a fetched message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attachment {
    /// Position among the message's attachments (0-based).
    pub index: u32,
    /// File name, decoded.
    pub filename: Option<String>,
    /// MIME type, e.g. `application/pdf`.
    pub content_type: String,
    /// Decoded size in bytes.
    pub size: u64,
    /// Whether the part is meant to be shown inline (e.g. an image in HTML).
    pub inline: bool,
    /// `Content-ID` without angle brackets, for `cid:` references in HTML.
    pub content_id: Option<String>,
}

/// The decoded content of one attachment
/// ([`OwnerHandle::fetch_attachment`](crate::OwnerHandle::fetch_attachment)).
///
/// **`filename` and `content_type` are the sender's, untrusted.** Never use them to
/// decide how to show or store the data without sanitising them.
#[derive(Clone, PartialEq, Eq)]
pub struct AttachmentContent {
    /// Position among the message's attachments (0-based), as in [`Attachment::index`].
    pub index: u32,
    /// File name, decoded, as the message gives it.
    pub filename: Option<String>,
    /// MIME type as the message gives it, lower case, e.g. `application/pdf`.
    pub content_type: String,
    /// The content, transfer-decoded (base64 or quoted-printable removed).
    pub data: Vec<u8>,
}

impl std::fmt::Debug for AttachmentContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentContent")
            .field("index", &self.index)
            .field("content_type", &self.content_type)
            .field("size", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// The decoded content of a message.
///
/// **`html` is the sender's HTML, unsanitised.** Front-ends must sanitise it and
/// block remote content before rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageBody {
    /// The message.
    pub message_id: MessageId,
    /// Plain-text body (all text parts joined). Converted from HTML if the message
    /// has only HTML.
    pub text: Option<String>,
    /// HTML body, if the message has one. Unsanitised.
    pub html: Option<String>,
    /// Attachments (not their content).
    pub attachments: Vec<Attachment>,
}

/// A message's HTML part prepared for display
/// ([`OwnerHandle::render_html`](crate::OwnerHandle::render_html)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageHtml {
    /// The message.
    pub message_id: MessageId,
    /// What can be shown.
    pub outcome: HtmlOutcome,
}

/// What [`MessageHtml`] holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlOutcome {
    /// The message has no HTML part.
    NoHtml,
    /// The sanitised HTML.
    Shown(crate::SafeHtml),
    /// The HTML cannot be shown safely; show the plain text instead.
    NotShown(crate::HtmlProblem),
}

/// What can be shown of a message's HTML part, without the HTML itself
/// ([`OwnerHandle::html_status`](crate::OwnerHandle::html_status)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlStatus {
    /// The message has no HTML part.
    NoHtml,
    /// The sanitised HTML can be shown.
    Shown {
        /// Remote images whose address was removed.
        remote_images_blocked: u32,
        /// Other images that could not be shown.
        images_removed: u32,
    },
    /// The HTML cannot be shown safely; show the plain text instead.
    NotShown(crate::HtmlProblem),
}

/// How a folder was synchronised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStrategy {
    /// QRESYNC: changed flags and expunged UIDs since the last known mod-sequence.
    Qresync,
    /// CONDSTORE: changed flags since the last mod-sequence; expunges by UID list.
    Condstore,
    /// No mod-sequences: all flags and the full UID list are fetched.
    Full,
}

/// Result of synchronising one folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderSyncReport {
    /// The folder.
    pub folder_id: FolderId,
    /// New messages stored.
    pub new_messages: u32,
    /// Messages whose flags changed.
    pub flag_updates: u32,
    /// Messages removed because they were expunged on the server.
    pub removed: u32,
    /// Whether local data was discarded because `UIDVALIDITY` changed.
    pub uidvalidity_reset: bool,
    /// Strategy used for flag and expunge detection.
    pub strategy: SyncStrategy,
    /// Not all new messages were fetched: the sync's time budget ran out, the
    /// account's message limit was reached, or the server did not return the
    /// requested messages. The next sync continues.
    pub partial: bool,
    /// The account holds as many messages as allowed
    /// ([`EngineLimits::max_messages_per_account`](crate::EngineLimits::max_messages_per_account));
    /// newer messages are not stored until messages are removed on the server.
    pub quota_reached: bool,
}

/// A folder whose sync failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FolderFailure {
    /// The folder.
    pub folder_id: FolderId,
    /// Why (client-safe).
    pub error: MailError,
}

/// Result of synchronising an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountSyncReport {
    /// The account.
    pub account_id: AccountId,
    /// Per-folder results, for folders that synced.
    pub folders: Vec<FolderSyncReport>,
    /// Folders that failed. Other folders still synced.
    pub failed: Vec<FolderFailure>,
    /// Folders not synced because the sync's time budget ran out. The next sync
    /// handles them.
    pub deferred: Vec<FolderId>,
    /// Folders removed locally because they no longer exist on the server.
    pub removed_folders: u32,
}

/// A recipient the SMTP server refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedRecipient {
    /// The address as given in the draft.
    pub address: String,
    /// The SMTP reply code (`4xx` temporary, `5xx` permanent).
    pub code: u16,
    /// The server's explanation (sanitised).
    pub reason: String,
}

/// What happened to the copy of a sent message in the account's Sent folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SentCopy {
    /// Stored in the Sent folder with `\Seen`, and in the local store.
    Saved {
        /// The Sent folder.
        folder_id: FolderId,
        /// The stored copy, if the follow-up sync found it.
        message_id: Option<MessageId>,
    },
    /// The account has no folder marked as Sent (by SPECIAL-USE or a common name).
    /// The message was sent; no copy was stored.
    NoSentFolder,
    /// The message **was sent**, but storing the copy failed. Do not resend.
    Failed {
        /// Why (client-safe).
        error: MailError,
    },
    /// Only for a send answered from its idempotency key: the message **was
    /// sent** earlier, and the outcome of that send's Sent copy is not recorded
    /// (still being saved, or the engine restarted meanwhile).
    Unknown,
}

/// The SMTP outcome of [`OwnerHandle::send_message`](crate::OwnerHandle::send_message).
///
/// It is only returned when the server accepted the message for at least one
/// recipient: **the message went out**. The Sent copy is saved afterwards; its
/// outcome comes from [`SendOutcome::sent_copy`](crate::SendOutcome::sent_copy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendReport {
    /// The `Message-ID` header of the sent message, without angle brackets.
    pub message_id: String,
    /// Recipients (To, Cc and Bcc) the server accepted.
    pub accepted: Vec<String>,
    /// Recipients the server refused. The message was sent to the others.
    pub rejected: Vec<RejectedRecipient>,
}

/// The messages a mail action applies to: messages and whole conversations, all
/// **in one folder**.
///
/// A conversation stands for its messages in [`ActionSelection::folder`] only:
/// its copies in other folders (a reply in Sent, an older message in Archive)
/// are never touched. A message or conversation that is not in the folder is not
/// found, exactly like one that does not exist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSelection {
    /// The folder the action works in.
    pub folder: FolderId,
    /// Single messages of the folder.
    pub messages: Vec<MessageId>,
    /// Conversations with at least one message in the folder.
    pub conversations: Vec<ConversationId>,
}

/// Flags to set (`Some(true)`), clear (`Some(false)`) or leave as they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagChange {
    /// `\Seen` (read).
    pub seen: Option<bool>,
    /// `\Flagged`.
    pub flagged: Option<bool>,
}

/// Where a move sends messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveTarget {
    /// A folder of the same account.
    Folder(FolderId),
    /// The account's Inbox.
    Inbox,
    /// The account's Archive folder (`\Archive`, or one named Archive).
    Archive,
    /// The account's Trash folder.
    Trash,
    /// The account's Junk folder.
    Junk,
}

/// What happened to one message of a mail action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    /// Done, and confirmed by the server.
    Done,
    /// The message was no longer on the server (another client moved or deleted
    /// it); it is removed locally.
    Gone,
    /// The server did not carry out the change for this message; nothing changed.
    Failed,
    /// Moving without `MOVE`: the server copied the message to the target but
    /// it was not removed from the source, so it is in both folders now. The
    /// original is not marked `\Deleted` (the mark was never set, or was cleared
    /// again).
    CopiedNotRemoved,
    /// Like `CopiedNotRemoved`, but the original may still be marked `\Deleted`
    /// in the source: clearing the mark failed (or the server could not be
    /// reached to clear it). Another mail program that expunges the folder would
    /// remove it; the copy in the target stays.
    CopiedMarkedDeleted,
    /// The change was cut off (the connection failed or the time limit ended
    /// it) or refused half-way, and whether this message moved is not known. It
    /// is in the source or the target (or both); both folders are compared with
    /// the server in full at their next sync.
    Unknown,
}

/// The outcome for one message of a mail action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    /// The message, as it was named (or found through its conversation).
    pub message: MessageId,
    /// What happened.
    pub outcome: ActionOutcome,
    /// After a move: the id of the stored copy in the target folder, when the
    /// server reported where it went (`COPYUID`). `None` means the target's next
    /// sync brings it in.
    pub moved_to: Option<MessageId>,
    /// After a flag change: the message's read and flagged state as the mail
    /// server reported it (`UID FETCH (FLAGS)` in the same session, right before
    /// the `UID STORE`), so the change can be undone exactly. Not the local
    /// copy, which may not have seen a change made in another program yet.
    /// `None` for moves, and when the server sent no flags for the message (then
    /// the earlier state is unknown and Undo leaves the message alone).
    #[serde(default)]
    pub before: Option<FlagState>,
}

/// A message's read and flagged state (for undoing a flag change).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagState {
    /// Read (`\Seen`).
    pub seen: bool,
    /// Flagged (`\Flagged`).
    pub flagged: bool,
    /// After a tag change ([`crate::tags::KeywordChange`]): whether the
    /// message had the tag's keyword just before it (D15). `None` for other
    /// changes.
    #[serde(default)]
    pub keyword: Option<bool>,
}

/// The outcome of a mail action, per message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionReport {
    /// The folder the action worked in.
    pub folder: FolderId,
    /// For a move: the folder the messages went to.
    pub target: Option<FolderId>,
    /// One entry per message, in UID order.
    pub results: Vec<ActionResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_from_imap() {
        let f = MessageFlags::from_imap([
            "\\Seen",
            "\\FLAGGED",
            "\\Recent",
            "$Forwarded",
            "$Forwarded",
        ]);
        assert!(f.seen && f.flagged && !f.answered);
        assert_eq!(f.keywords, vec!["$Forwarded".to_owned()]);
    }

    #[test]
    fn role_round_trip() {
        for r in [
            FolderRole::Inbox,
            FolderRole::Sent,
            FolderRole::Drafts,
            FolderRole::Trash,
            FolderRole::Junk,
            FolderRole::Archive,
            FolderRole::All,
            FolderRole::Flagged,
        ] {
            assert_eq!(FolderRole::parse(r.as_str()), Some(r));
        }
    }
}
