//! The local mail store on SQLite.
//!
//! All SQL lives in this module; callers use the typed methods of [`Store`]. The
//! store never holds secrets.
//!
//! Methods are synchronous. The [`Engine`](crate::Engine) runs them on Tokio's
//! blocking thread pool.
//!
//! ## Owners
//!
//! Every lookup that resolves an id a caller supplied (account, folder,
//! conversation, message, cached body) takes the caller's [`OwnerId`] and joins
//! `accounts` on it in the query itself, so an id of another owner finds nothing,
//! exactly like an id that does not exist. The sync writes (`insert_messages`,
//! `update_flags`, `set_sync_state` …) take ids the engine obtained from such a
//! lookup under the account's lock; they are never reached with a caller's id.

mod actions;
mod calendar;
mod calendar_export;
mod calendar_subscriptions;
mod calendar_transfer;
mod calendar_write;
mod contacts;
mod contacts_merge;
mod dav;
mod drafts;
#[cfg(feature = "postgres")]
pub mod import_desc;
pub(crate) mod later;
mod migrations;
#[cfg(feature = "postgres")]
mod pg;
#[cfg(feature = "postgres")]
mod pg_schema;
mod pictures;
mod saved_searches;
mod signatures;
mod sql;
mod tag_list;
mod tags;

#[cfg(feature = "postgres")]
pub use pg::{DEFAULT_MAIL_SCHEMA, MAIL_IDLE_IN_TRANSACTION_TIMEOUT, MAIL_LOCK_TIMEOUT};

pub(crate) use actions::{ActionTarget, Moved};
pub(crate) use calendar::{EventSearchPage, RangeRow, RangeRows, SearchRow};
pub(crate) use calendar_subscriptions::{
    CreateRefused, FetchRecord, NewSubscription, SubscriptionRow,
};
pub(crate) use calendar_transfer::{NewTransfer, TransferRow};
pub(crate) use calendar_write::{
    account_addresses, DeletedEventFacts, DeletedMeeting, ReminderState, WritableCalendar,
    WritableEvent,
};
pub(crate) use contacts::{DeletedCopy, ExportText, KeptCopy, Visible, WritableContact};
pub(crate) use contacts_merge::{MergeCopy, MergeKept, MergeRole, MergeRow};
#[cfg(test)]
pub(crate) use dav::ItemsStored;
pub(crate) use dav::{Cap, DavCaps, ItemIndex, NewItem, StoredCollection, SyncEnd, SyncState};
pub(crate) use drafts::{CopyState, DraftCopy, NewDraftCopy};

use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use wemailit_sql::rusqlite::{Connection, OpenFlags};
use wemailit_sql::{params, Conn, OptionalExt, Row};

/// The result of the adapter's calls (row closures and row helpers).
type SqlResult<T> = wemailit_sql::Result<T>;
use serde::Serialize;

use crate::config::AccountConfig;
use crate::error::{Error, Result};
use crate::model::{
    Account, AccountId, Conversation, ConversationId, ConversationPage, ConversationSummary,
    EmailAddress, Folder, FolderId, FolderRole, MessageFlags, MessageId, MessageSummary, Paging,
    RecordedSyncOutcome, SearchPage, SearchResult, SyncOutcome,
};
use crate::owner::OwnerId;
use crate::thread::{normalize_subject, ThreadScope};

/// SQL for the [`ThreadScope`] of the folder aliased `f` (see
/// [`ThreadScope::sql_value`]).
const FOLDER_SCOPE_SQL: &str = "(CASE f.role WHEN 'junk' THEN 1 WHEN 'trash' THEN 2 ELSE 0 END)";

/// Messages read per conversation to collect list-view participants.
const PARTICIPANT_ROWS: i64 = 50;
/// Conversations with the same subject checked by the subject fallback.
const SUBJECT_CANDIDATES: i64 = 20;
/// Messages per conversation read to find its participants for the subject fallback.
const PARTICIPANT_CHECK_ROWS: i64 = 200;
/// Most folders stored per account. A server listing more fails the sync instead
/// of making the store (and every folder listing) arbitrarily large.
pub(crate) const MAX_FOLDERS: usize = 10_000;

/// The most bytes the store keeps of a text that is a whole key of a B-tree
/// index and cannot be cut (a folder's `path`, a DAV `href_key`, an
/// `address_key`), on both back ends: what such a column holds must fit one
/// PostgreSQL index entry (at most about 2,700 bytes on 8 KiB pages, less
/// the other columns of the key; values that do not compress fail above
/// it), and SQLite keeps the same so a store moved from one to the other
/// fits. Longer values are left out, never cut (a cut one would name
/// another folder, item or address).
pub(crate) const MAX_INDEXED_TEXT_BYTES: usize = sql::PG_MAX_KEY_BYTES;

/// Whether a listed folder can be stored: no U+0000 in its path or
/// delimiter ([`crate::nul_text`]; the IMAP client already leaves these
/// out: a path with U+0000 cannot be stored, and a replaced one could name
/// another folder), and a path of at most [`MAX_INDEXED_TEXT_BYTES`].
fn storable_folder(f: &RemoteFolder) -> bool {
    !f.path.contains('\0')
        && f.path.len() <= MAX_INDEXED_TEXT_BYTES
        && !f.delimiter.as_deref().is_some_and(|d| d.contains('\0'))
}

/// A folder as reported by the server's `LIST`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteFolder {
    /// Raw mailbox name as used on the wire.
    pub path: String,
    /// Decoded name for display.
    pub name: String,
    pub delimiter: Option<String>,
    pub role: Option<FolderRole>,
    pub selectable: bool,
}

/// Per-folder IMAP sync state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FolderSyncState {
    pub uidvalidity: Option<u32>,
    pub uidnext: Option<u32>,
    pub highestmodseq: Option<u64>,
}

/// Everything needed to store a newly fetched message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NewMessage {
    pub uid: u32,
    pub modseq: Option<u64>,
    pub flags: MessageFlags,
    pub date: Option<i64>,
    pub internal_date: Option<i64>,
    pub subject: Option<String>,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub message_id_header: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub size: u32,
    pub has_attachments: bool,
    pub snippet: Option<String>,
    /// Holds a calendar part (from `BODYSTRUCTURE`); `None`: not known.
    pub has_invitation: Option<bool>,
    /// The file names of its parts (from `BODYSTRUCTURE`, bounded by
    /// [`crate::imap::session::attachment_names`]); `None`: not known.
    pub attachment_names: Option<Vec<String>>,
}

/// The text `messages.attachment_names` keeps for `names`: one per line
/// (a name never holds a line break: the IMAP reader makes control
/// characters spaces).
pub(crate) fn attachment_names_text(names: &[String]) -> String {
    names.join("\n")
}

impl NewMessage {
    /// Whether any of its texts holds U+0000 ([`crate::nul_text`]).
    fn has_nul(&self) -> bool {
        let addresses = || self.from.iter().chain(&self.to).chain(&self.cc);
        let opt = |s: &Option<String>| s.as_deref().is_some_and(|s| s.contains('\0'));
        let any = |list: &[String]| list.iter().any(|s| s.contains('\0'));
        opt(&self.subject)
            || opt(&self.snippet)
            || opt(&self.message_id_header)
            || any(&self.in_reply_to)
            || any(&self.references)
            || any(&self.flags.keywords)
            || self.attachment_names.as_deref().is_some_and(any)
            || addresses().any(|a| a.address.contains('\0') || opt(&a.name))
    }

    /// Replaces U+0000 with U+FFFD in every text ([`crate::nul_text`]).
    pub(crate) fn clean_nul(&mut self) {
        if !self.has_nul() {
            return;
        }
        let opt = |s: &mut Option<String>| {
            if let Some(s) = s {
                crate::nul_text::clean_in_place(s);
            }
        };
        opt(&mut self.subject);
        opt(&mut self.snippet);
        opt(&mut self.message_id_header);
        for s in self
            .in_reply_to
            .iter_mut()
            .chain(&mut self.references)
            .chain(&mut self.flags.keywords)
            .chain(self.attachment_names.iter_mut().flatten())
        {
            crate::nul_text::clean_in_place(s);
        }
        for a in self.from.iter_mut().chain(&mut self.to).chain(&mut self.cc) {
            crate::nul_text::clean_in_place(&mut a.address);
            opt(&mut a.name);
        }
    }

    /// Whether a text the store keeps in an index is longer than `conn`
    /// can index ([`sql::index_key`]; PostgreSQL only).
    fn has_long_key(&self, conn: &Conn) -> bool {
        let long = |s: &str| sql::index_key(conn, s).len() < s.len();
        self.message_id_header.as_deref().is_some_and(long)
            || self
                .in_reply_to
                .iter()
                .chain(&self.references)
                .any(|s| long(s))
    }

    /// The message as the store writes it on `conn`: U+0000 replaced (the
    /// sync does it already; this is the store's own guard, so a NUL from a
    /// path that was missed can never fail a batch of new mail), and on
    /// PostgreSQL its `Message-ID`, `In-Reply-To` and `References` ids cut
    /// to what an index takes ([`sql::index_key`]), so an absurdly long one
    /// cannot fail the batch either.
    pub(super) fn storable(&self, conn: &Conn) -> std::borrow::Cow<'_, Self> {
        let nul = self.has_nul();
        let long = self.has_long_key(conn);
        if !nul && !long {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut clean = self.clone();
        clean.clean_nul();
        if long {
            let cut = |s: &mut String| {
                let end = sql::index_key(conn, s).len();
                s.truncate(end);
            };
            if let Some(id) = clean.message_id_header.as_mut() {
                cut(id);
            }
            for s in clean.in_reply_to.iter_mut().chain(&mut clean.references) {
                cut(s);
            }
        }
        std::borrow::Cow::Owned(clean)
    }
}

/// What a folder's message lookup needs to fetch a body from the server. Also the
/// guard for storing it: a body is only stored while the message still has this
/// folder, UID and `UIDVALIDITY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MessageLocation {
    pub account_id: AccountId,
    pub folder_id: FolderId,
    pub folder_path: String,
    pub uidvalidity: Option<u32>,
    pub uid: u32,
    /// `RFC822.SIZE` as reported during sync.
    pub size: u32,
}

/// What a `send_message` idempotency key is known as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendKeyState {
    /// Not seen before (or expired); now recorded as pending.
    New,
    /// A send with this key is in progress, or was interrupted (by a crash) at an
    /// unknown point.
    Pending,
    /// Sent: the report and, once saved, the Sent copy outcome (JSON).
    Sent {
        report_json: String,
        sent_copy_json: Option<String>,
    },
    /// The message may or may not have been sent.
    Unknown,
}

/// What [`Store::search`] looks for, already checked by the engine.
#[derive(Debug, Clone)]
pub(crate) struct StoreSearch<'a> {
    /// The words searched for ([`crate::search::search_terms`]); turned into
    /// the back end's query by the store, never raw user text. `None`: no
    /// words, every message matching `filters` (then a filter is set).
    pub terms: Option<&'a crate::search::SearchTerms>,
    /// The accounts searched (all of them the caller's own and visible).
    pub accounts: &'a [AccountId],
    /// Only this folder (of one of `accounts`).
    pub folder: Option<FolderId>,
    /// Only folders of this scope (the folder's own when `folder` is set);
    /// `None`: every scope (Include Junk And Trash). Ignored when
    /// `filters.folders` names folders: those are searched, whatever their
    /// scope.
    pub scope: Option<ThreadScope>,
    /// The conditions besides the words (checked by the engine: bounded,
    /// folders of the owner).
    pub filters: &'a crate::model::SearchFilters,
    /// The order of the conversations.
    pub sort: crate::model::SearchSort,
    pub paging: Paging,
    /// Longest time the search may run; then it fails with [`Error::Timeout`].
    pub timeout: Duration,
    /// Set by the caller to stop the search early (it gave up); then it fails
    /// with [`SEARCH_CANCELLED`].
    pub cancel: Option<Arc<AtomicBool>>,
}

/// The FTS5 query run for `fts` (from [`crate::search::SearchTerms::fts5`]) over
/// `accounts` (not empty): the words only in the text columns, and the row's
/// `account` token one of `accounts` (store migration 5), so the index itself
/// narrows to the searcher's accounts.
pub(crate) fn search_match(accounts: &[AccountId], fts: &str) -> String {
    let tokens = accounts
        .iter()
        .map(|a| format!("\"a{}\"", a.0))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("account : ({tokens}) AND {{subject people body}} : ({fts})")
}

/// `text` as a `LIKE` pattern that matches any text containing it, ASCII
/// letters folded to lower case: `\`, `%` and `_` are escaped (with
/// `ESCAPE '\'`), so nothing typed is ever a wildcard.
pub(crate) fn like_contains(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c.to_ascii_lowercase());
    }
    out.push('%');
    out
}

/// The error of a search stopped by its caller ([`StoreSearch::cancel`]).
pub(crate) const SEARCH_CANCELLED: Error = Error::Timeout("searching the stored mail (cancelled)");

/// The store, on SQLite (the desktop app) or PostgreSQL (the server, feature
/// `postgres`) through the database adapter (`wemailit_sql`). What differs
/// between the two is in `sql.rs`; the PostgreSQL schema in `pg_schema.rs`.
///
/// Deadlines and cancel flags of long reads (search, recipient lookups) are
/// the adapter's [`Conn::watch`]: on SQLite a progress handler interrupts a
/// statement past the deadline or once the flag is set; on PostgreSQL a
/// watch thread cancels the running statement, and the store also checks
/// the deadline between statements.
#[derive(Debug)]
pub(crate) struct Store {
    conn: Conn,
    /// When the connection was last handed out ([`Store::usable`]).
    used: std::time::Instant,
    /// Tests: the PostgreSQL schema this store lives in, emptied for the
    /// next test store (or dropped) after the connection closes (fields
    /// drop in order).
    #[cfg(all(test, feature = "postgres"))]
    test_db: Option<test_support::TestSchema>,
}

const MESSAGE_COLUMNS: &str = "m.id, m.account_id, m.folder_id, m.conversation_id, m.uid, \
     m.seen, m.answered, m.flagged, m.deleted, m.draft, m.keywords_json, \
     COALESCE(m.date, m.internal_date), m.subject, m.from_json, m.to_json, m.cc_json, \
     m.message_id_header, m.in_reply_to_json, m.references_json, m.size, \
     m.has_attachments, m.snippet, m.has_invitation";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Maps a rusqlite error of the SQLite-only calls (opening, pragmas) into the
/// adapter's error, which renders without SQL text or values.
fn sqlite<T>(result: wemailit_sql::rusqlite::Result<T>) -> SqlResult<T> {
    result.map_err(wemailit_sql::Error::from)
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| Error::Store(format!("encoding JSON: {e}")))
}

/// A message's keywords as `keywords_json` keeps them: U+0000 replaced
/// ([`crate::nul_text::clean_json`]), on every path that writes the column,
/// since PostgreSQL reads it as `jsonb` ([`sql::forwarded`]) and refuses a
/// `\u0000` escape there.
fn keywords_json(keywords: &[String]) -> Result<String> {
    let json = to_json(keywords)?;
    Ok(match crate::nul_text::clean_json(&json) {
        std::borrow::Cow::Borrowed(_) => json,
        std::borrow::Cow::Owned(clean) => clean,
    })
}

/// A column-conversion error for stored JSON that does not parse. It names
/// serde's error category only: serde's message can quote the stored text.
fn json_error(e: &serde_json::Error) -> wemailit_sql::Error {
    wemailit_sql::Error::Column {
        index: 0,
        reason: format!("stored JSON does not parse ({:?})", e.classify()),
    }
}

fn from_json<T: DeserializeOwned>(text: &str) -> SqlResult<T> {
    serde_json::from_str(text).map_err(|e| json_error(&e))
}

/// An unsigned 32-bit column (the adapter range-checks it).
fn u32_col(row: &Row<'_>, idx: usize) -> SqlResult<u32> {
    row.get(idx)
}

fn opt_u32_col(row: &Row<'_>, idx: usize) -> SqlResult<Option<u32>> {
    row.get(idx)
}

fn modseq_to_sql(v: Option<u64>) -> Result<Option<i64>> {
    v.map(|v| {
        i64::try_from(v).map_err(|_| Error::protocol(format!("mod-sequence {v} out of range")))
    })
    .transpose()
}

fn message_from_row(row: &Row<'_>) -> SqlResult<MessageSummary> {
    let keywords: Vec<String> = from_json(&row.get::<String>(10)?)?;
    Ok(MessageSummary {
        id: MessageId(row.get(0)?),
        account_id: AccountId(row.get(1)?),
        folder_id: FolderId(row.get(2)?),
        conversation_id: ConversationId(row.get(3)?),
        uid: u32_col(row, 4)?,
        flags: MessageFlags {
            seen: row.get(5)?,
            answered: row.get(6)?,
            flagged: row.get(7)?,
            deleted: row.get(8)?,
            draft: row.get(9)?,
            keywords,
        },
        date: row.get(11)?,
        subject: row.get(12)?,
        from: from_json(&row.get::<String>(13)?)?,
        to: from_json(&row.get::<String>(14)?)?,
        cc: from_json(&row.get::<String>(15)?)?,
        message_id_header: row.get(16)?,
        in_reply_to: from_json(&row.get::<String>(17)?)?,
        references: from_json(&row.get::<String>(18)?)?,
        size: u32_col(row, 19)?,
        has_attachments: row.get(20)?,
        snippet: row.get(21)?,
        has_invitation: row.get(22)?,
    })
}

fn folder_from_row(row: &Row<'_>) -> SqlResult<Folder> {
    let role: Option<String> = row.get(4)?;
    Ok(Folder {
        id: FolderId(row.get(0)?),
        account_id: AccountId(row.get(1)?),
        name: row.get(2)?,
        delimiter: row.get(3)?,
        role: role.as_deref().and_then(FolderRole::parse),
        selectable: row.get(5)?,
        total_count: u32_col(row, 6)?,
        unread_count: u32_col(row, 7)?,
        last_synced_at: row.get(8)?,
    })
}

/// Folder columns; the query must constrain `a.owner` (accounts `a` are joined).
const FOLDER_SELECT: &str =
    "SELECT f.id, f.account_id, f.name, f.delimiter, f.role, f.selectable, \
       (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id), \
       (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id AND m.seen = 0), \
       f.last_synced_at \
     FROM folders f JOIN accounts a ON a.id = f.account_id";

impl Store {
    /// Opens (creating if needed) the database file at `path` and migrates it.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = sqlite(Connection::open(path))?;
        sqlite(conn.pragma_update(None, "journal_mode", "WAL"))?;
        Self::init(conn)
    }

    /// Opens an additional **read-only** connection to an already migrated
    /// database file (WAL mode: readers do not block the writer or each other).
    pub fn open_reader(path: &Path) -> Result<Self> {
        let conn = sqlite(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ))?;
        sqlite(conn.busy_timeout(std::time::Duration::from_secs(5)))?;
        sqlite(conn.pragma_update(None, "query_only", "ON"))?;
        // See `init`: temporary data must not need a writable directory.
        sqlite(conn.pragma_update(None, "temp_store", "MEMORY"))?;
        // The progress handler behind search and recipient deadlines is
        // required: without it the store does not open.
        let conn = Conn::try_from_sqlite(conn)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if usize::try_from(version).ok() != Some(migrations::MIGRATIONS.len()) {
            return Err(Error::Store(
                "reader opened on an unmigrated database".into(),
            ));
        }
        Ok(Self::from_conn(conn))
    }

    fn from_conn(conn: Conn) -> Self {
        Self {
            conn,
            used: std::time::Instant::now(),
            #[cfg(all(test, feature = "postgres"))]
            test_db: None,
        }
    }

    /// PostgreSQL: whether this store's connection can be used for the next
    /// call: not broken, no transaction left open, and after `idle_check`
    /// unused, answering `SELECT 1` (the first call after a database restart
    /// then connects again instead of failing). The engine drops the store
    /// and connects again when not. Always true on SQLite (a file or
    /// in-memory database is never replaced; a transaction a panic left
    /// open is rolled back instead, see [`Store::roll_back_open_transaction`]).
    pub(crate) fn usable(&mut self, idle_check: Duration) -> bool {
        if self.conn.dialect() != wemailit_sql::Dialect::Postgres {
            return true;
        }
        if self.needs_replacing()
            || (self.used.elapsed() >= idle_check && self.conn.execute("SELECT 1", []).is_err())
        {
            return false;
        }
        self.used = std::time::Instant::now();
        true
    }

    /// Whether the store is on PostgreSQL.
    pub(crate) fn on_postgres(&self) -> bool {
        self.conn.dialect() == wemailit_sql::Dialect::Postgres
    }

    /// The PostgreSQL session's process id (tests).
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) fn session_id_for_tests(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT CAST(pg_backend_pid() AS BIGINT)", [], |r| r.get(0))?)
    }

    /// PostgreSQL: whether the connection broke (closed, or a rollback that
    /// could not be confirmed) or a transaction was left open; the engine
    /// drops such a store after a call. Never on SQLite.
    pub(crate) fn needs_replacing(&self) -> bool {
        self.conn.dialect() == wemailit_sql::Dialect::Postgres
            && (self.conn.is_broken() || self.conn.in_transaction())
    }

    /// Runs `f` in one read transaction, so multi-query reads see one snapshot
    /// (and none of them writes).
    pub fn read<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = self.conn.read()?;
        let result = f(self);
        drop(tx); // read-only: roll back
        result
    }

    /// Rolls back a transaction a panic left open (the engine calls it when
    /// it takes the writer back after a panic), and closes a deadline or
    /// cancel flag left open.
    pub(crate) fn roll_back_open_transaction(&mut self) {
        self.conn.reset_after_panic();
    }

    /// Opens a transaction and leaves it open, as an operation that panics
    /// mid-way would (tests). Behind the adapter's back on purpose.
    #[cfg(test)]
    pub(crate) fn begin_and_leave_open_for_tests(&mut self) -> Result<()> {
        if let Some(conn) = self.conn.as_sqlite() {
            sqlite(conn.execute_batch("BEGIN IMMEDIATE; CREATE TABLE half_done (x INTEGER);"))?;
        } else {
            // Through the adapter (it must know the transaction is open),
            // and left open by forgetting its guard.
            let tx = sql::write_tx(&self.conn)?;
            tx.batch("CREATE TABLE half_done (x INTEGER)")?;
            std::mem::forget(tx);
        }
        Ok(())
    }

    /// Whether no transaction is open, and whether `half_done` exists (tests).
    #[cfg(test)]
    pub(crate) fn idle_and_half_done_for_tests(&self) -> Result<(bool, bool)> {
        let exists: i64 = self.conn.query_row(
            sql::pick(
                &self.conn,
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'half_done'",
                "SELECT COUNT(*) FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_name = 'half_done'",
            ),
            [],
            |r| r.get(0),
        )?;
        Ok((!self.conn.in_transaction(), exists > 0))
    }

    /// Opens a private in-memory database.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(sqlite(Connection::open_in_memory())?)
    }

    fn init(conn: Connection) -> Result<Self> {
        sqlite(conn.pragma_update(None, "foreign_keys", "ON"))?;
        sqlite(conn.pragma_update(None, "synchronous", "NORMAL"))?;
        sqlite(conn.busy_timeout(std::time::Duration::from_secs(5)))?;
        // Sorts, temporary indexes and index rebuilds otherwise spill to files
        // in the temporary directory, which the container's read-only file
        // system does not have.
        sqlite(conn.pragma_update(None, "temp_store", "MEMORY"))?;
        // As in `open_reader`: the progress handler is required.
        let conn = Conn::try_from_sqlite(conn)?;
        migrations::migrate(&conn)?;
        Self::init_conn(conn)
    }

    /// What opening does on a migrated database of either back end.
    fn init_conn(conn: Conn) -> Result<Self> {
        if conn.dialect() == wemailit_sql::Dialect::Postgres {
            migrations::ensure_store_id(&conn)?;
        }
        let mut store = Self::from_conn(conn);
        // A failure leaves the request in place for the next open; the old
        // index still answers meanwhile.
        if let Err(err) = store.reindex_contacts(contacts::REINDEX_TIME) {
            tracing::warn!(error = %err, "indexing the stored contacts again failed");
        }
        if let Err(err) = store.reindex_calendar(calendar::REINDEX_TIME) {
            tracing::warn!(error = %err, "indexing the stored events again failed");
        }
        // Sent messages kept for Save To Sent past their time (also swept at
        // each sync of their account).
        if let Err(err) = store.sweep_all_sent_copies(now()) {
            tracing::warn!(error = %err, "dropping old kept sent messages failed");
        }
        Ok(store)
    }

    /// The database's random identifier (see `migrations::ensure_store_id`).
    pub fn store_id(&self) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [migrations::STORE_ID_KEY],
            |r| r.get(0),
        )?)
    }

    /// Every value in every table as text (tests check secrets never land here).
    #[cfg(test)]
    pub fn dump_all(&self) -> Result<String> {
        use std::fmt::Write as _;
        use wemailit_sql::ValueRef;
        let mut out = String::new();
        let tables: Vec<String> = self.conn.query_map(
            sql::pick(
                &self.conn,
                "SELECT name FROM sqlite_master WHERE type = 'table'",
                "SELECT table_name::text FROM information_schema.tables \
                 WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
            ),
            [],
            |r| r.get(0),
        )?;
        for table in tables {
            // PostgreSQL: the search documents (`tsvector`) as text.
            let columns = if self.conn.dialect() == wemailit_sql::Dialect::Postgres {
                let columns: Vec<(String, String)> = self.conn.query_map(
                    "SELECT column_name::text, data_type::text FROM information_schema.columns \
                     WHERE table_schema = current_schema() AND table_name = ?1 \
                     ORDER BY ordinal_position",
                    [table.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                columns
                    .iter()
                    .map(|(name, kind)| {
                        if kind == "tsvector" {
                            format!("\"{name}\"::text")
                        } else {
                            format!("\"{name}\"")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                "*".to_owned()
            };
            self.conn
                .prepare(&format!("SELECT {columns} FROM \"{table}\""))?
                .query_each([], |row| {
                    for i in 0..row.len() {
                        match row.get_ref(i)? {
                            ValueRef::Text(t) => out.push_str(t),
                            ValueRef::Blob(b) => out.push_str(&String::from_utf8_lossy(b)),
                            ValueRef::Integer(n) => {
                                let _ = write!(out, "Integer({n})");
                            }
                            ValueRef::Real(n) => {
                                let _ = write!(out, "Real({n})");
                            }
                            other => {
                                let _ = write!(out, "{other:?}");
                            }
                        }
                        out.push('\n');
                    }
                    Ok(())
                })?;
        }
        Ok(out)
    }

    /// Tries a write through a shared reference (tests check that reader
    /// connections refuse it).
    #[cfg(test)]
    pub fn try_write(&self) -> Result<()> {
        self.conn.execute("DELETE FROM send_keys", [])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            sql::pick(
                &self.conn,
                "PRAGMA user_version",
                "SELECT COALESCE(MAX(version), 0)::bigint FROM schema_version",
            ),
            [],
            |r| r.get(0),
        )?)
    }

    // ---------------------------------------------------------------- accounts

    /// Stores a new account of `owner`, unless the owner already has `max`
    /// accounts (then `None`). The configuration must already be validated.
    #[cfg(test)]
    pub fn insert_account(
        &mut self,
        owner: &OwnerId,
        config: &AccountConfig,
        max: u32,
    ) -> Result<Option<AccountId>> {
        Ok(self
            .insert_account_then(owner, config, max, |_| Ok(()))?
            .map(|(id, ())| id))
    }

    /// [`Self::insert_account`], calling `before_commit` with the new id while
    /// the account is not committed yet, so not visible to any other
    /// connection; returns the id and what `before_commit` returned. When it
    /// fails, nothing is stored.
    pub fn insert_account_then<T>(
        &mut self,
        owner: &OwnerId,
        config: &AccountConfig,
        max: u32,
        before_commit: impl FnOnce(AccountId) -> Result<T>,
    ) -> Result<Option<(AccountId, T)>> {
        let tx = sql::write_tx(&self.conn)?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM accounts WHERE owner = ?1",
            [owner.as_str()],
            |r| r.get(0),
        )?;
        if count >= i64::from(max) {
            return Ok(None);
        }
        let id = AccountId(tx.query_row(
            "INSERT INTO accounts (owner, config_json, created_at) VALUES (?1, ?2, ?3) \
             RETURNING id",
            params![owner.as_str(), to_json(config)?, now()],
            |r| r.get(0),
        )?);
        let before = before_commit(id)?;
        tx.commit()?;
        Ok(Some((id, before)))
    }

    /// The account `id` if it belongs to `owner`.
    pub fn account(&self, owner: &OwnerId, id: AccountId) -> Result<Option<Account>> {
        let json: Option<String> = self
            .conn
            .prepare_cached("SELECT config_json FROM accounts WHERE id = ?1 AND owner = ?2")?
            .query_row(params![id.0, owner.as_str()], |r| r.get(0))
            .optional()?;
        json.map(|j| {
            Ok(Account {
                id,
                config: from_json(&j)?,
            })
        })
        .transpose()
    }

    /// The accounts of `owner`.
    pub fn accounts(&self, owner: &OwnerId) -> Result<Vec<Account>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, config_json FROM accounts WHERE owner = ?1 ORDER BY id")?;
        let rows = stmt.query_map([owner.as_str()], |r| {
            Ok(Account {
                id: AccountId(r.get(0)?),
                config: from_json(&r.get::<String>(1)?)?,
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The owner of every account (tests check the migration).
    #[cfg(test)]
    pub fn owners(&self) -> Result<Vec<(AccountId, OwnerId)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, owner FROM accounts ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((AccountId(r.get(0)?), r.get::<String>(1)?)))?;
        rows.map(|r| {
            let (id, owner) = r?;
            Ok((id, OwnerId::from_stored(owner)?))
        })
        .collect()
    }

    /// Deletes an account of `owner` and everything stored for it. Returns whether
    /// it existed (and belonged to `owner`).
    pub fn delete_account(&mut self, owner: &OwnerId, id: AccountId) -> Result<bool> {
        let tx = sql::write_tx(&self.conn)?;
        let exists = tx
            .query_row(
                "SELECT 1 FROM accounts WHERE id = ?1 AND owner = ?2",
                params![id.0, owner.as_str()],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok(false);
        }
        tx.execute("DELETE FROM message_bodies WHERE account_id = ?1", [id.0])?;
        tx.execute("DELETE FROM messages WHERE account_id = ?1", [id.0])?;
        tx.execute("DELETE FROM conversations WHERE account_id = ?1", [id.0])?;
        tx.execute("DELETE FROM send_keys WHERE account_id = ?1", [id.0])?;
        tx.execute(
            "DELETE FROM draft_sent_copies WHERE account_id = ?1",
            [id.0],
        )?;
        dav::delete_account_dav(&tx, id, None)?;
        let n = tx.execute(
            "DELETE FROM accounts WHERE id = ?1 AND owner = ?2",
            params![id.0, owner.as_str()],
        )?;
        // The owner's last account gone: "asked for calendars once" goes
        // too, so a later account is not searched without a new request.
        tx.execute(
            "DELETE FROM dav_consent WHERE owner = ?1 \
                 AND NOT EXISTS (SELECT 1 FROM accounts WHERE owner = ?1)",
            [owner.as_str()],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Records `outcome` (now) as the last sync outcome of account `id` of
    /// `owner`. Returns whether the account exists (and belongs to `owner`).
    pub fn set_sync_outcome(
        &mut self,
        owner: &OwnerId,
        id: AccountId,
        outcome: SyncOutcome,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE accounts SET sync_outcome = ?3, sync_outcome_at = ?4 \
             WHERE id = ?1 AND owner = ?2",
            params![id.0, owner.as_str(), outcome.as_str(), now()],
        )?;
        Ok(n > 0)
    }

    /// The last sync outcome recorded for account `id` of `owner`, if any. An
    /// unknown stored value reads as none.
    pub fn sync_outcome(
        &self,
        owner: &OwnerId,
        id: AccountId,
    ) -> Result<Option<RecordedSyncOutcome>> {
        let row: Option<(Option<String>, Option<i64>)> = self
            .conn
            .prepare_cached(
                "SELECT sync_outcome, sync_outcome_at FROM accounts WHERE id = ?1 AND owner = ?2",
            )?
            .query_row(params![id.0, owner.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        Ok(match row {
            Some((Some(name), Some(at))) => {
                SyncOutcome::parse(&name).map(|outcome| RecordedSyncOutcome { outcome, at })
            }
            _ => None,
        })
    }

    /// Saves new settings for account `id` of `owner` (validated already). With
    /// `fresh_folders`, the account's stored mail (folders, messages, cached
    /// bodies, conversations) is removed first and these folders stored instead,
    /// all in one transaction. Returns whether the account exists.
    pub fn update_account_servers(
        &mut self,
        owner: &OwnerId,
        id: AccountId,
        config: &AccountConfig,
        fresh_folders: Option<&[RemoteFolder]>,
    ) -> Result<bool> {
        if fresh_folders.is_some_and(|f| f.len() > MAX_FOLDERS) {
            return Err(crate::imap::session::too_many_folders());
        }
        let tx = sql::write_tx(&self.conn)?;
        let old: Option<String> = tx
            .query_row(
                "SELECT config_json FROM accounts WHERE id = ?1 AND owner = ?2",
                params![id.0, owner.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(old) = old else {
            return Ok(false);
        };
        let n = tx.execute(
            "UPDATE accounts SET config_json = ?3 WHERE id = ?1 AND owner = ?2",
            params![id.0, owner.as_str(), to_json(config)?],
        )?;
        if n == 0 {
            return Ok(false);
        }
        // Calendars and address books live on the mail host: pointing the
        // account at another host drops them (an unreadable old config too),
        // so nothing found on the old host is ever asked of the new one.
        let old_host = from_json::<AccountConfig>(&old)
            .ok()
            .map(|c| crate::dav::host_key(&c.imap.host));
        let new_host = crate::dav::host_key(&config.imap.host);
        if old_host.as_deref() != Some(new_host.as_str()) {
            // Calendars subscribed by address are WeMailIt's own: they move
            // to the new host with their events.
            dav::delete_account_dav(&tx, id, Some(&new_host))?;
        }
        if let Some(folders) = fresh_folders {
            tx.execute("DELETE FROM message_bodies WHERE account_id = ?1", [id.0])?;
            tx.execute("DELETE FROM messages WHERE account_id = ?1", [id.0])?;
            tx.execute("DELETE FROM conversations WHERE account_id = ?1", [id.0])?;
            tx.execute("DELETE FROM folders WHERE account_id = ?1", [id.0])?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO folders (account_id, path, name, delimiter, role, selectable) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for f in folders.iter().filter(|f| storable_folder(f)) {
                insert.execute(params![
                    id.0,
                    f.path,
                    f.name,
                    f.delimiter,
                    f.role.map(FolderRole::as_str),
                    f.selectable
                ])?;
            }
            drop(insert);
        }
        tx.commit()?;
        Ok(true)
    }

    /// How many more messages the account of `folder` may store under `cap`.
    pub fn message_room(&self, folder: FolderId, cap: u64) -> Result<u64> {
        let n: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM messages \
                 WHERE account_id = (SELECT account_id FROM folders WHERE id = ?1)",
            )?
            .query_row([folder.0], |r| r.get(0))?;
        Ok(cap.saturating_sub(u64::try_from(n).unwrap_or(0)))
    }

    // ------------------------------------------------------- send idempotency

    /// Looks up `key` of `account`, and records it as pending if it is new.
    /// Entries older than `retention_secs` are forgotten first, and at most
    /// `max_keys` are kept per account (the oldest completed ones go).
    pub fn send_key_begin(
        &mut self,
        account: AccountId,
        key: &str,
        retention_secs: i64,
        max_keys: u32,
    ) -> Result<SendKeyState> {
        let tx = sql::write_tx(&self.conn)?;
        let at = now();
        tx.execute(
            "DELETE FROM send_keys WHERE created_at < ?1",
            [at.saturating_sub(retention_secs)],
        )?;
        let existing: Option<(String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT state, report_json, sent_copy_json FROM send_keys \
                 WHERE account_id = ?1 AND key = ?2",
                params![account.0, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let state = if let Some((state, report, copy)) = existing {
            match (state.as_str(), report) {
                ("sent", Some(report_json)) => SendKeyState::Sent {
                    report_json,
                    sent_copy_json: copy,
                },
                ("pending", _) => SendKeyState::Pending,
                _ => SendKeyState::Unknown,
            }
        } else {
            let row = sql::row_order(&tx);
            tx.execute(
                &format!(
                    "DELETE FROM send_keys WHERE account_id = ?1 AND state != 'pending' AND \
                     {row} NOT IN (SELECT {row} FROM send_keys WHERE account_id = ?1 \
                       ORDER BY created_at DESC, {row} DESC LIMIT ?2)"
                ),
                params![account.0, max_keys.saturating_sub(1)],
            )?;
            tx.execute(
                "INSERT INTO send_keys (account_id, key, state, created_at) \
                 VALUES (?1, ?2, 'pending', ?3)",
                params![account.0, key, at],
            )?;
            SendKeyState::New
        };
        tx.commit()?;
        Ok(state)
    }

    /// Whether `key` of `account` is recorded (sent, pending or with an unknown
    /// outcome) and younger than `retention_secs`: a send with it would answer
    /// from the record ([`Self::send_key_begin`]) and never send. Changes
    /// nothing.
    pub fn send_key_known(
        &self,
        account: AccountId,
        key: &str,
        retention_secs: i64,
    ) -> Result<bool> {
        let found: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT 1 FROM send_keys WHERE account_id = ?1 AND key = ?2 AND created_at >= ?3",
            )?
            .query_row(
                params![account.0, key, now().saturating_sub(retention_secs)],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// The recorded report of a completed operation with `key` of `account`,
    /// younger than `retention_secs`. Changes nothing.
    pub fn send_key_report(
        &self,
        account: AccountId,
        key: &str,
        retention_secs: i64,
    ) -> Result<Option<String>> {
        let found: Option<Option<String>> = self
            .conn
            .prepare_cached(
                "SELECT report_json FROM send_keys WHERE account_id = ?1 AND key = ?2 \
                 AND state = 'sent' AND created_at >= ?3",
            )?
            .query_row(
                params![account.0, key, now().saturating_sub(retention_secs)],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.flatten())
    }

    /// Records the outcome of a send with `key`: `Some(report)` sent, `None` the
    /// outcome is unknown.
    pub fn send_key_finish(
        &mut self,
        account: AccountId,
        key: &str,
        report_json: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE send_keys SET state = ?3, report_json = ?4 WHERE account_id = ?1 AND key = ?2",
            params![
                account.0,
                key,
                if report_json.is_some() {
                    "sent"
                } else {
                    "unknown"
                },
                report_json
            ],
        )?;
        Ok(())
    }

    /// Records the Sent copy outcome of a send with `key`.
    pub fn send_key_sent_copy(&mut self, account: AccountId, key: &str, json: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE send_keys SET sent_copy_json = ?3 WHERE account_id = ?1 AND key = ?2",
            params![account.0, key, json],
        )?;
        Ok(())
    }

    /// Forgets `key` (nothing was sent: a retry may send).
    pub fn send_key_forget(&mut self, account: AccountId, key: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM send_keys WHERE account_id = ?1 AND key = ?2",
            params![account.0, key],
        )?;
        Ok(())
    }

    // ----------------------------------------------------------------- folders

    /// Makes the stored folder list match `remote`: inserts new folders, updates
    /// names, roles and flags, and deletes folders (with their messages) that no
    /// longer exist. Returns the number of deleted folders. More than
    /// [`MAX_FOLDERS`] folders are refused.
    pub fn replace_folders(&mut self, account: AccountId, remote: &[RemoteFolder]) -> Result<u32> {
        if remote.len() > MAX_FOLDERS {
            return Err(crate::imap::session::too_many_folders());
        }
        let storable = |f: &&RemoteFolder| storable_folder(f);
        let wanted: HashSet<&str> = remote
            .iter()
            .filter(storable)
            .map(|f| f.path.as_str())
            .collect();
        let tx = sql::write_tx(&self.conn)?;
        let existing: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, path FROM folders WHERE account_id = ?1")?;
            let rows = stmt.query_map([account.0], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<SqlResult<_>>()?
        };
        let mut removed = 0u32;
        for (id, path) in &existing {
            if !wanted.contains(path.as_str()) {
                tx.execute("DELETE FROM messages WHERE folder_id = ?1", [id])?;
                tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
                removed += 1;
            }
        }
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO folders (account_id, path, name, delimiter, role, selectable) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT (account_id, path) DO UPDATE SET \
                   name = excluded.name, delimiter = excluded.delimiter, \
                   role = excluded.role, selectable = excluded.selectable",
            )?;
            for f in remote.iter().filter(storable) {
                upsert.execute(params![
                    account.0,
                    f.path,
                    &*crate::nul_text::clean_str(&f.name),
                    f.delimiter,
                    f.role.map(FolderRole::as_str),
                    f.selectable
                ])?;
            }
        }
        delete_empty_conversations(&tx, account)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Folders of an account of `owner`: `INBOX` first, then the other special
    /// folders, then by name. Empty for an account of another owner.
    pub fn folders(&self, owner: &OwnerId, account: AccountId) -> Result<Vec<Folder>> {
        let sql = format!(
            "{FOLDER_SELECT} WHERE f.account_id = ?1 AND a.owner = ?2 ORDER BY \
             CASE f.role WHEN 'inbox' THEN 0 WHEN 'drafts' THEN 1 WHEN 'sent' THEN 2 \
               WHEN 'archive' THEN 3 WHEN 'junk' THEN 4 WHEN 'trash' THEN 5 ELSE 6 END, \
             {}",
            sql::nocase(&self.conn, "f.name")
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![account.0, owner.as_str()], folder_from_row)?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The folder `id` if its account belongs to `owner`.
    pub fn folder(&self, owner: &OwnerId, id: FolderId) -> Result<Option<Folder>> {
        let sql = format!("{FOLDER_SELECT} WHERE f.id = ?1 AND a.owner = ?2");
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row(params![id.0, owner.as_str()], folder_from_row)
            .optional()?)
    }

    /// The raw IMAP path of a folder of `owner`.
    pub fn folder_path(&self, owner: &OwnerId, id: FolderId) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT f.path FROM folders f JOIN accounts a ON a.id = f.account_id \
                 WHERE f.id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![id.0, owner.as_str()], |r| r.get(0))
            .optional()?)
    }

    pub fn sync_state(&self, folder: FolderId) -> Result<FolderSyncState> {
        self.conn
            .query_row(
                "SELECT uidvalidity, uidnext, highestmodseq FROM folders WHERE id = ?1",
                [folder.0],
                |r| {
                    let modseq: Option<i64> = r.get(2)?;
                    Ok(FolderSyncState {
                        uidvalidity: opt_u32_col(r, 0)?,
                        uidnext: opt_u32_col(r, 1)?,
                        highestmodseq: modseq.and_then(|m| u64::try_from(m).ok()),
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound {
                what: "folder",
                id: folder.0,
            })
    }

    /// Records how many messages the mail server reported in `folder` when
    /// a sync opened it (`EXISTS`; search.html D20).
    pub fn set_server_messages(&mut self, folder: FolderId, exists: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE folders SET server_messages = ?2 WHERE id = ?1",
            params![folder.0, i64::from(exists)],
        )?;
        Ok(())
    }

    /// Records a completed sync.
    pub fn set_sync_state(&mut self, folder: FolderId, state: FolderSyncState) -> Result<()> {
        self.conn.execute(
            "UPDATE folders SET uidvalidity = ?2, uidnext = ?3, highestmodseq = ?4, \
             last_synced_at = ?5 WHERE id = ?1",
            params![
                folder.0,
                state.uidvalidity,
                state.uidnext,
                modseq_to_sql(state.highestmodseq)?,
                now()
            ],
        )?;
        Ok(())
    }

    /// Discards all messages of a folder and its sync state (after a `UIDVALIDITY`
    /// change). Returns the number of removed messages.
    pub fn reset_folder(&mut self, folder: FolderId, uidvalidity: u32) -> Result<u32> {
        let tx = sql::write_tx(&self.conn)?;
        let account: i64 = tx.query_row(
            "SELECT account_id FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )?;
        let n = tx.execute("DELETE FROM messages WHERE folder_id = ?1", [folder.0])?;
        tx.execute(
            "UPDATE folders SET uidvalidity = ?2, uidnext = NULL, highestmodseq = NULL \
             WHERE id = ?1",
            params![folder.0, uidvalidity],
        )?;
        delete_empty_conversations(&tx, AccountId(account))?;
        tx.commit()?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// UIDs stored for a folder, ascending.
    pub fn uids(&self, folder: FolderId) -> Result<Vec<u32>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT uid FROM messages WHERE folder_id = ?1 ORDER BY uid")?;
        let rows = stmt.query_map([folder.0], |r| u32_col(r, 0))?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    // ---------------------------------------------------------------- messages

    /// Stores new messages of a folder without a cap (tests).
    #[cfg(test)]
    pub fn insert_messages(&mut self, folder: FolderId, messages: &[NewMessage]) -> Result<u32> {
        Ok(self.insert_messages_capped(folder, messages, u64::MAX)?.0)
    }

    /// Stores new messages of a folder and threads them, in UID order, while the
    /// account holds fewer than `cap` messages. Messages whose UID is already stored
    /// only get their flags updated. Returns how many were new, and the lowest UID
    /// not stored because of the cap.
    pub fn insert_messages_capped(
        &mut self,
        folder: FolderId,
        messages: &[NewMessage],
        cap: u64,
    ) -> Result<(u32, Option<u32>)> {
        let tx = sql::write_tx(&self.conn)?;
        let (account, role): (i64, Option<String>) = tx.query_row(
            "SELECT account_id, role FROM folders WHERE id = ?1",
            [folder.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let account = AccountId(account);
        let scope = ThreadScope::of(role.as_deref().and_then(FolderRole::parse));
        let own = own_address(&tx, account)?;
        let stored: i64 = tx.query_row(
            "SELECT COUNT(*) FROM messages WHERE account_id = ?1",
            [account.0],
            |r| r.get(0),
        )?;
        let mut room = cap.saturating_sub(u64::try_from(stored).unwrap_or(0));
        let mut ordered: Vec<&NewMessage> = messages.iter().collect();
        ordered.sort_by_key(|m| m.uid);
        let mut inserted = 0u32;
        let mut first_unstored = None;
        let mut new_ids: Vec<i64> = Vec::new();
        for m in ordered {
            let storable = m.storable(&tx);
            let m: &NewMessage = &storable;
            if update_flags_tx(&tx, folder, m.uid, &m.flags, m.modseq)? {
                continue;
            }
            if room == 0 {
                first_unstored.get_or_insert(m.uid);
                continue;
            }
            room -= 1;
            let conversation = assign_conversation(&tx, account, scope, &own, m)?;
            let message_id: i64 = tx.query_row(
                "INSERT INTO messages (account_id, folder_id, conversation_id, uid, modseq, \
                   seen, answered, flagged, deleted, draft, keywords_json, date, internal_date, \
                   subject, from_json, to_json, cc_json, message_id_header, in_reply_to_json, \
                   references_json, size, has_attachments, snippet, has_invitation, \
                   attachment_names) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                   ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25) RETURNING id",
                params![
                    account.0,
                    folder.0,
                    conversation.0,
                    m.uid,
                    modseq_to_sql(m.modseq)?,
                    m.flags.seen,
                    m.flags.answered,
                    m.flags.flagged,
                    m.flags.deleted,
                    m.flags.draft,
                    keywords_json(&m.flags.keywords)?,
                    m.date,
                    m.internal_date,
                    m.subject,
                    to_json(&m.from)?,
                    to_json(&m.to)?,
                    to_json(&m.cc)?,
                    m.message_id_header,
                    to_json(&m.in_reply_to)?,
                    to_json(&m.references)?,
                    m.size,
                    m.has_attachments,
                    m.snippet,
                    m.has_invitation,
                    m.attachment_names.as_deref().map(attachment_names_text),
                ],
                |r| r.get(0),
            )?;
            let refs: BTreeSet<&str> = m
                .references
                .iter()
                .chain(&m.in_reply_to)
                .map(String::as_str)
                .collect();
            for r in refs {
                tx.execute(
                    "INSERT INTO message_refs (message_id, account_id, ref) VALUES (?1, ?2, ?3)",
                    params![message_id, account.0, r],
                )?;
            }
            new_ids.push(message_id);
            inserted += 1;
        }
        sql::refresh_search(&tx, &new_ids)?;
        tx.commit()?;
        Ok((inserted, first_unstored))
    }

    /// Updates the flags of stored messages. Unknown UIDs are ignored. Returns how
    /// many messages actually changed.
    pub fn update_flags(
        &mut self,
        folder: FolderId,
        updates: &[(u32, MessageFlags, Option<u64>)],
    ) -> Result<u32> {
        let tx = sql::write_tx(&self.conn)?;
        let mut changed = 0u32;
        for (uid, flags, modseq) in updates {
            let before: Option<(bool, bool, bool, bool, bool, String)> = tx
                .query_row(
                    "SELECT seen, answered, flagged, deleted, draft, keywords_json FROM messages \
                     WHERE folder_id = ?1 AND uid = ?2",
                    params![folder.0, uid],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()?;
            let Some(before) = before else { continue };
            let after = (
                flags.seen,
                flags.answered,
                flags.flagged,
                flags.deleted,
                flags.draft,
                keywords_json(&flags.keywords)?,
            );
            update_flags_tx(&tx, folder, *uid, flags, *modseq)?;
            if before != after {
                changed += 1;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Removes messages by UID (expunged on the server). Returns how many existed.
    /// A draft copy that goes this way takes the sent messages kept for its
    /// Save To Sent with it.
    pub fn remove_uids(&mut self, folder: FolderId, uids: &[u32]) -> Result<u32> {
        self.remove_uids_with(folder, uids, true)
    }

    /// [`Self::remove_uids`] of stored copies that are fetched again at once
    /// (they did not match the server's): the message is still there, so
    /// what is kept for it stays.
    pub(crate) fn remove_uids_to_fetch_again(
        &mut self,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<u32> {
        self.remove_uids_with(folder, uids, false)
    }

    fn remove_uids_with(&mut self, folder: FolderId, uids: &[u32], gone: bool) -> Result<u32> {
        if uids.is_empty() {
            return Ok(0);
        }
        let tx = sql::write_tx(&self.conn)?;
        let account: i64 = tx.query_row(
            "SELECT account_id FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )?;
        let mut removed = 0u32;
        {
            let mut stmt =
                tx.prepare_cached("DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in uids {
                if gone {
                    drafts::forget_sent_copies_of(&tx, folder, *uid)?;
                }
                if stmt.execute(params![folder.0, uid])? > 0 {
                    removed += 1;
                }
            }
        }
        delete_empty_conversations(&tx, AccountId(account))?;
        tx.commit()?;
        Ok(removed)
    }

    /// The message `id` if its account belongs to `owner`.
    pub fn message(&self, owner: &OwnerId, id: MessageId) -> Result<Option<MessageSummary>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages m JOIN accounts a ON a.id = m.account_id \
             WHERE m.id = ?1 AND a.owner = ?2"
        );
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row(params![id.0, owner.as_str()], message_from_row)
            .optional()?)
    }

    /// How many messages `folder` of `owner` holds, and what Apply To Mail
    /// Already Here checks of its newest `limit` (by date, then id): only the
    /// columns a rule can test. Nothing for another owner's folder.
    pub(crate) fn apply_candidates(
        &self,
        owner: &OwnerId,
        folder: FolderId,
        limit: u32,
    ) -> Result<(u32, Vec<crate::filter_apply::Candidate>)> {
        let total: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM messages m JOIN accounts a ON a.id = m.account_id \
                 WHERE m.folder_id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![folder.0, owner.as_str()], |r| r.get(0))?;
        let addresses = |json: String| -> SqlResult<Vec<String>> {
            Ok(from_json::<Vec<EmailAddress>>(&json)?
                .into_iter()
                .map(|a| a.address)
                .collect())
        };
        let rows = self
            .conn
            .prepare_cached(
                "SELECT m.id, m.seen, m.flagged, m.deleted, m.subject, m.from_json, \
                 m.to_json, m.cc_json, m.size, m.has_attachments \
                 FROM messages m JOIN accounts a ON a.id = m.account_id \
                 WHERE m.folder_id = ?1 AND a.owner = ?2 \
                 ORDER BY COALESCE(m.date, m.internal_date) DESC NULLS LAST, m.id DESC LIMIT ?3",
            )?
            .query_map(params![folder.0, owner.as_str(), i64::from(limit)], |r| {
                let mut to_cc = addresses(r.get(6)?)?;
                to_cc.extend(addresses(r.get(7)?)?);
                Ok(crate::filter_apply::Candidate {
                    id: MessageId(r.get(0)?),
                    seen: r.get(1)?,
                    flagged: r.get(2)?,
                    deleted: r.get(3)?,
                    subject: r.get(4)?,
                    from: addresses(r.get(5)?)?,
                    to_cc,
                    size: u32_col(r, 8)?,
                    has_attachments: r.get(9)?,
                })
            })?
            .collect::<SqlResult<Vec<_>>>()?;
        Ok((u32::try_from(total).unwrap_or(u32::MAX), rows))
    }

    /// Where the message `id` of `owner` lives on the server.
    pub fn message_location(
        &self,
        owner: &OwnerId,
        id: MessageId,
    ) -> Result<Option<MessageLocation>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT m.account_id, m.folder_id, f.path, f.uidvalidity, m.uid, m.size \
                 FROM messages m JOIN folders f ON f.id = m.folder_id \
                   JOIN accounts a ON a.id = m.account_id \
                 WHERE m.id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![id.0, owner.as_str()], |r| {
                Ok(MessageLocation {
                    account_id: AccountId(r.get(0)?),
                    folder_id: FolderId(r.get(1)?),
                    folder_path: r.get(2)?,
                    uidvalidity: opt_u32_col(r, 3)?,
                    uid: u32_col(r, 4)?,
                    size: u32_col(r, 5)?,
                })
            })
            .optional()?)
    }

    /// The newest stored message in `folder` with the given `Message-ID` header.
    pub fn message_by_header(
        &self,
        folder: FolderId,
        message_id_header: &str,
    ) -> Result<Option<MessageId>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE folder_id = ?1 AND message_id_header = ?2 \
                 ORDER BY uid DESC LIMIT 1",
                params![folder.0, message_id_header],
                |r| Ok(MessageId(r.get(0)?)),
            )
            .optional()?)
    }

    /// The stored messages of `owner` in `folder` with one of `uids` (only
    /// those that are stored; nothing for another owner's folder). For a
    /// search on the mail server, which names its hits by UID: the caller
    /// checks that the folder's stored `UIDVALIDITY` is the server's.
    pub fn messages_by_uid(
        &self,
        owner: &OwnerId,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages m JOIN accounts a ON a.id = m.account_id \
             WHERE m.folder_id = ?1 AND a.owner = ?2 AND m.uid = ?3"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut out = Vec::with_capacity(uids.len());
        for uid in uids {
            if let Some(found) = stmt
                .query_row(params![folder.0, owner.as_str(), *uid], message_from_row)
                .optional()?
            {
                out.push(found);
            }
        }
        Ok(out)
    }

    /// The cached raw message of `owner`, if it was fetched before. Marks it as
    /// used (the cache evicts the least recently used bodies first).
    pub fn raw_body(&mut self, owner: &OwnerId, id: MessageId) -> Result<Option<Vec<u8>>> {
        let raw: Option<Vec<u8>> = self
            .conn
            .prepare_cached(
                "SELECT b.raw FROM message_bodies b JOIN accounts a ON a.id = b.account_id \
                 WHERE b.message_id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![id.0, owner.as_str()], |r| r.get(0))
            .optional()?;
        if raw.is_some() {
            // One statement: no write transaction needed (this engine's
            // writer is its only writing connection).
            self.conn.execute(
                "UPDATE message_bodies SET used_at = ?2 WHERE message_id = ?1",
                params![id.0, now()],
            )?;
        }
        Ok(raw)
    }

    /// Caches a fetched raw message and refines the summary from the full parse,
    /// **only if** message `id` still is the message at `expected` (same account,
    /// folder, UID and `UIDVALIDITY`): a body fetched for a message that was removed
    /// or replaced meanwhile is never attached to anything else. Returns whether the
    /// message was still there.
    ///
    /// The account's cached bodies are kept within `quota` bytes by evicting the
    /// least recently used ones; a body larger than `quota` is not cached at all.
    ///
    /// `search_text` is the body's plain text for the search index (see
    /// [`crate::search::body_text`]); it is kept with the cached body and goes with
    /// it.
    #[allow(clippy::too_many_arguments)]
    pub fn store_body(
        &mut self,
        id: MessageId,
        expected: &MessageLocation,
        raw: &[u8],
        has_attachments: bool,
        snippet: Option<&str>,
        search_text: &str,
        quota: u64,
    ) -> Result<bool> {
        // The store's own guard ([`crate::nul_text`]): a NUL never fails the write.
        let snippet = snippet.map(crate::nul_text::clean_str);
        let snippet = snippet.as_deref();
        let search_text = crate::nul_text::clean_str(search_text);
        let search_text: &str = &search_text;
        let tx = sql::write_tx(&self.conn)?;
        let present = tx
            .query_row(
                "SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE m.id = ?1 AND m.account_id = ?2 AND m.folder_id = ?3 AND m.uid = ?4 \
                   AND f.uidvalidity IS NOT DISTINCT FROM CAST(?5 AS BIGINT)",
                params![
                    id.0,
                    expected.account_id.0,
                    expected.folder_id.0,
                    expected.uid,
                    expected.uidvalidity
                ],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !present {
            return Ok(false);
        }
        tx.execute(
            "UPDATE messages SET has_attachments = ?2, snippet = COALESCE(?3, snippet) \
             WHERE id = ?1",
            params![id.0, has_attachments, snippet],
        )?;
        let size = u64::try_from(raw.len()).unwrap_or(u64::MAX);
        if size <= quota {
            let at = now();
            tx.execute(
                "INSERT INTO message_bodies (message_id, account_id, raw, size, fetched_at, \
                   used_at, search_text) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6) \
                 ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, \
                   size = excluded.size, fetched_at = excluded.fetched_at, \
                   used_at = excluded.used_at, search_text = excluded.search_text",
                params![
                    id.0,
                    expected.account_id.0,
                    raw,
                    i64::try_from(size).unwrap_or(i64::MAX),
                    at,
                    search_text
                ],
            )?;
            evict_bodies(&tx, expected.account_id, quota, id)?;
        }
        sql::refresh_search(&tx, &[id.0])?;
        tx.commit()?;
        Ok(true)
    }

    /// Records the search text of a cached body that has none yet (cached before
    /// the search index existed). `id` comes from an owner-checked lookup.
    pub fn fill_search_text(&mut self, id: MessageId, search_text: &str) -> Result<()> {
        let tx = sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE message_bodies SET search_text = ?2 \
             WHERE message_id = ?1 AND search_text IS NULL",
            params![id.0, &*crate::nul_text::clean_str(search_text)],
        )?;
        if n > 0 {
            sql::refresh_search(&tx, &[id.0])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records the attachment file names of message `id` from its parsed
    /// body (search.html D29) when none are known yet (a message stored
    /// before migration 34, or whose `BODYSTRUCTURE` was not read): a no-op
    /// otherwise. Names only, never the files' contents; bounded as at sync.
    pub fn fill_attachment_names(&mut self, id: MessageId, names: &[String]) -> Result<()> {
        let mut kept = Vec::new();
        for name in names {
            if !crate::imap::session::push_attachment_name(&mut kept, name) {
                break;
            }
        }
        let tx = sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE messages SET attachment_names = ?2 \
             WHERE id = ?1 AND attachment_names IS NULL",
            params![id.0, attachment_names_text(&kept)],
        )?;
        if n > 0 {
            sql::refresh_search(&tx, &[id.0])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Up to `limit` UIDs of `folder` whose message has attachments but no
    /// file names known yet (stored before migration 34), newest first: what
    /// a sync fills in (search.html D29).
    pub fn uids_missing_attachment_names(&self, folder: FolderId, limit: u32) -> Result<Vec<u32>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT uid FROM messages WHERE folder_id = ?1 AND has_attachments = 1 \
             AND attachment_names IS NULL ORDER BY uid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![folder.0, i64::from(limit)], |r| u32_col(r, 0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Records the file names read from the `BODYSTRUCTURE` of messages of
    /// `folder` by UID (none known for them yet; a no-op for one that has
    /// some). An empty list records "none" (a structure that could not be
    /// read), so it is not asked for again.
    pub fn fill_attachment_names_by_uid(
        &mut self,
        folder: FolderId,
        found: &[(u32, Vec<String>)],
    ) -> Result<u32> {
        let tx = sql::write_tx(&self.conn)?;
        let mut changed = Vec::new();
        for (uid, names) in found {
            let mut kept = Vec::new();
            for name in names {
                if !crate::imap::session::push_attachment_name(&mut kept, name) {
                    break;
                }
            }
            let id: Option<i64> = tx
                .query_row(
                    "UPDATE messages SET attachment_names = ?3 \
                     WHERE folder_id = ?1 AND uid = ?2 AND attachment_names IS NULL \
                     RETURNING id",
                    params![folder.0, i64::from(*uid), attachment_names_text(&kept)],
                    |r| r.get(0),
                )
                .optional()?;
            changed.extend(id);
        }
        if !changed.is_empty() {
            sql::refresh_search(&tx, &changed)?;
        }
        tx.commit()?;
        Ok(u32::try_from(changed.len()).unwrap_or(u32::MAX))
    }

    /// Forgets the attachment names of `folder`'s messages, as for mail stored
    /// before migration 34 (tests).
    #[cfg(test)]
    pub fn forget_attachment_names(&mut self, folder: FolderId) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET attachment_names = NULL WHERE folder_id = ?1",
            [folder.0],
        )?;
        Ok(())
    }

    /// The server's message count kept for `folder` (tests).
    #[cfg(test)]
    pub fn server_messages(&self, folder: FolderId) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            "SELECT server_messages FROM folders WHERE id = ?1",
            [folder.0],
            |r| r.get(0),
        )?)
    }

    /// Total bytes of cached bodies of an account.
    #[cfg(test)]
    pub fn cached_body_bytes(&self, account: AccountId) -> Result<u64> {
        let total: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM message_bodies WHERE account_id = ?1",
            [account.0],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    // ----------------------------------------------------------- conversations

    /// Conversations with at least one message in `folder`, newest activity first.
    /// Counts, dates, snippet and participants cover the whole conversation across
    /// folders, but only folders of the same [`ThreadScope`] as `folder`: Junk and
    /// Trash never contribute to the listing of another folder, and vice versa.
    ///
    /// `None` if the folder does not exist or belongs to another owner.
    #[cfg(test)]
    pub fn conversations_in_folder(
        &self,
        owner: &OwnerId,
        folder: FolderId,
        paging: Paging,
    ) -> Result<Option<ConversationPage>> {
        self.conversations_listing(owner, folder, paging, false)
    }

    /// [`Self::conversations_in_folder`]; with `drafts` (the folder is the
    /// account's Drafts folder, as the engine resolves it) one row per draft
    /// message instead, each naming its draft ([`ConversationSummary::draft`],
    /// see [`Self::drafts_listing`]).
    pub fn conversations_listing(
        &self,
        owner: &OwnerId,
        folder: FolderId,
        paging: Paging,
        drafts: bool,
    ) -> Result<Option<ConversationPage>> {
        let paging = Paging {
            offset: paging.offset,
            limit: paging.limit.min(Paging::MAX_LIMIT),
        };
        let Some(role): Option<Option<String>> = self
            .conn
            .prepare_cached(
                "SELECT f.role FROM folders f JOIN accounts a ON a.id = f.account_id \
                 WHERE f.id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![folder.0, owner.as_str()], |r| r.get(0))
            .optional()?
        else {
            return Ok(None);
        };
        if drafts {
            return self.drafts_listing(folder, paging).map(Some);
        }
        let scope = ThreadScope::of(role.as_deref().and_then(FolderRole::parse)).sql_value();
        let total: i64 = self.conn.query_row(
            "SELECT COUNT(DISTINCT conversation_id) FROM messages WHERE folder_id = ?1",
            [folder.0],
            |r| r.get(0),
        )?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.conversation_id, COUNT(*), SUM(CASE WHEN m.seen = 0 THEN 1 ELSE 0 END), \
               MAX(m.flagged), MAX(m.has_attachments), \
               MAX(COALESCE(m.date, m.internal_date)) AS latest, \
               MAX(m.answered), MAX({forwarded}) \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.conversation_id IN \
               (SELECT conversation_id FROM messages WHERE folder_id = ?1) \
               AND {FOLDER_SCOPE_SQL} = ?4 \
             GROUP BY m.conversation_id \
             ORDER BY latest DESC NULLS LAST, m.conversation_id DESC \
             LIMIT ?2 OFFSET ?3",
            forwarded = sql::forwarded(&self.conn),
        ))?;
        let rows = stmt.query_map(params![folder.0, paging.limit, paging.offset, scope], |r| {
            Ok((
                ConversationId(r.get(0)?),
                u32_col(r, 1)?,
                u32_col(r, 2)?,
                r.get::<bool>(3)?,
                r.get::<bool>(4)?,
                r.get::<Option<i64>>(5)?,
                (r.get::<bool>(6)?, r.get::<bool>(7)?),
            ))
        })?;
        let rows: Vec<_> = rows.collect::<SqlResult<_>>()?;
        let ids: Vec<ConversationId> = rows.iter().map(|r| r.0).collect();
        let mut keywords = self.folder_keywords(folder, &ids)?;
        let mut items = Vec::with_capacity(rows.len());
        for (id, message_count, unread_count, flagged, has_attachments, latest_date, marks) in rows
        {
            let (subject, snippet, participants) = self.summary_parts(id, scope)?;
            let (answered, forwarded) = marks;
            let keywords = keywords.remove(&id).unwrap_or_default();
            items.push(ConversationSummary {
                id,
                subject,
                participants,
                message_count,
                unread_count,
                flagged,
                answered,
                forwarded,
                has_attachments,
                latest_date,
                snippet,
                keywords,
                draft: None,
            });
        }
        Ok(Some(ConversationPage {
            items,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            paging,
        }))
    }

    /// Searches the index for conversations with a message matching
    /// `search.fts` in `search.accounts` of `owner` (and `search.folder`, if set),
    /// in folders of `search.scope` only. Newest matching message first. The
    /// whole search runs under `search.timeout`; past it, it fails with
    /// [`Error::Timeout`].
    pub fn search(&self, owner: &OwnerId, search: &StoreSearch<'_>) -> Result<SearchPage> {
        let cancelled = || {
            search
                .cancel
                .as_ref()
                .is_some_and(|f| f.load(Ordering::Relaxed))
        };
        if cancelled() {
            return Err(SEARCH_CANCELLED);
        }
        let watch = self.conn.watch(search.timeout, search.cancel.clone())?;
        let result = self.search_now(owner, search);
        let expired = watch.expired();
        drop(watch);
        match result {
            Err(_) if cancelled() => Err(SEARCH_CANCELLED),
            Err(_) if expired => Err(Error::Timeout("searching the stored mail")),
            other => other,
        }
    }

    /// The `FROM ... WHERE` of the messages `search` matches, with its
    /// parameters (bare `?`, in order), or `None` when nothing can match.
    ///
    /// The owner is checked in the query too, beside the engine's own check of
    /// the account list; the index query itself is narrowed to those accounts
    /// (SQLite: `search_match`; PostgreSQL: the account lexemes of
    /// `SearchTerms::tsquery`), so other accounts' rows never reach the join.
    /// Every typed text is a bound parameter: the words only as the index
    /// query built from normalised tokens, the filters only as escaped `LIKE`
    /// patterns ([`like_contains`]) or a JSON list.
    // One condition per filter, each with its bound parameter beside it: kept
    // together so the order of `?` and parameters can be checked at a glance.
    #[allow(clippy::too_many_lines)]
    fn search_hits(
        &self,
        owner: &OwnerId,
        search: &StoreSearch<'_>,
        accounts: &[i64],
    ) -> Option<(String, Vec<wemailit_sql::Value>)> {
        use std::fmt::Write as _;
        use wemailit_sql::Value;
        let pg = self.conn.dialect() == wemailit_sql::Dialect::Postgres;
        let pick =
            |sqlite: &'static str, postgres: &'static str| sql::pick(&self.conn, sqlite, postgres);
        let mut sql = String::new();
        let mut params: Vec<Value> = Vec::new();
        match search.terms {
            Some(terms) if !pg => {
                sql.push_str(
                    "FROM message_search \
                     JOIN messages m ON m.id = message_search.rowid \
                     JOIN folders f ON f.id = m.folder_id \
                     JOIN accounts a ON a.id = m.account_id \
                     WHERE message_search MATCH ? AND ",
                );
                params.push(Value::Text(search_match(search.accounts, &terms.fts5())));
            }
            // Built from normalised tokens only, bound as a parameter:
            // nothing typed is ever read as `tsquery` syntax.
            Some(terms) => {
                let query = terms.tsquery(accounts)?;
                sql.push_str(
                    "FROM message_search s \
                     JOIN messages m ON m.id = s.message_id \
                     JOIN folders f ON f.id = m.folder_id \
                     JOIN accounts a ON a.id = m.account_id \
                     WHERE s.doc @@ CAST(CAST(? AS TEXT) AS TSQUERY) AND ",
                );
                params.push(Value::Text(query));
            }
            None => sql.push_str(
                "FROM messages m \
                 JOIN folders f ON f.id = m.folder_id \
                 JOIN accounts a ON a.id = m.account_id \
                 WHERE ",
            ),
        }
        sql.push_str("a.owner = ? AND ");
        params.push(Value::Text(owner.as_str().to_owned()));
        sql.push_str(pick(
            "m.account_id IN (SELECT value FROM json_each(?))",
            "m.account_id = ANY(?)",
        ));
        params.push(Value::IntList(accounts.to_vec()));
        let filters = search.filters;
        if let Some(folder) = search.folder {
            sql.push_str(" AND m.folder_id = ?");
            params.push(Value::Integer(folder.0));
        }
        if !filters.folders.is_empty() {
            sql.push_str(pick(
                " AND m.folder_id IN (SELECT value FROM json_each(?))",
                " AND m.folder_id = ANY(?)",
            ));
            params.push(Value::IntList(
                filters.folders.iter().map(|f| f.0).collect(),
            ));
        } else if search.folder.is_none() {
            if let Some(scope) = search.scope {
                let _ = write!(sql, " AND {FOLDER_SCOPE_SQL} = ?");
                params.push(Value::Integer(scope.sql_value()));
            }
        }
        // ASCII letters folded on both back ends (PostgreSQL: the "C"
        // collation's `lower`).
        let lower = |expr: &str| {
            if pg {
                format!("lower(({expr}) COLLATE \"C\")")
            } else {
                format!("lower({expr})")
            }
        };
        let (name, address) = if pg {
            ("p.value->>'name'", "p.value->>'address'")
        } else {
            (
                "json_extract(p.value, '$.name')",
                "json_extract(p.value, '$.address')",
            )
        };
        let person = format!(
            "({} LIKE ? ESCAPE '\\' OR {} LIKE ? ESCAPE '\\')",
            lower(&format!("COALESCE({name}, '')")),
            lower(&format!("COALESCE({address}, '')")),
        );
        if let Some(from) = &filters.from {
            let _ = write!(
                sql,
                " AND EXISTS (SELECT 1 FROM {} WHERE {person})",
                pick(
                    "json_each(m.from_json) p",
                    "jsonb_array_elements(m.from_json::jsonb) AS p(value)",
                )
            );
            let pattern = like_contains(from);
            params.push(Value::Text(pattern.clone()));
            params.push(Value::Text(pattern));
        }
        if let Some(to) = &filters.sent_to {
            let _ = write!(
                sql,
                " AND EXISTS (SELECT 1 FROM {} WHERE {person})",
                pick(
                    "(SELECT value FROM json_each(m.to_json) \
                      UNION ALL SELECT value FROM json_each(m.cc_json)) p",
                    "(SELECT jsonb_array_elements(m.to_json::jsonb) AS value \
                      UNION ALL SELECT jsonb_array_elements(m.cc_json::jsonb)) p",
                )
            );
            let pattern = like_contains(to);
            params.push(Value::Text(pattern.clone()));
            params.push(Value::Text(pattern));
        }
        if let Some(subject) = &filters.subject {
            for word in subject.split_whitespace() {
                let _ = write!(
                    sql,
                    " AND {} LIKE ? ESCAPE '\\'",
                    lower("COALESCE(m.subject, '')")
                );
                params.push(Value::Text(like_contains(word)));
            }
        }
        if let Some(after) = filters.after {
            sql.push_str(" AND COALESCE(m.date, m.internal_date) >= ?");
            params.push(Value::Integer(after));
        }
        if let Some(before) = filters.before {
            sql.push_str(" AND COALESCE(m.date, m.internal_date) < ?");
            params.push(Value::Integer(before));
        }
        if filters.has_attachment {
            sql.push_str(" AND m.has_attachments = 1");
        }
        if filters.unread {
            sql.push_str(" AND m.seen = 0");
        }
        if filters.flagged {
            sql.push_str(" AND m.flagged = 1");
        }
        if let Some(keywords) = &filters.keywords {
            let (not, list) = match keywords {
                crate::model::KeywordFilter::AnyOf(list) => ("", list),
                crate::model::KeywordFilter::NoneOf(list) => ("NOT ", list),
            };
            let _ = write!(
                sql,
                " AND {not}EXISTS (SELECT 1 FROM {})",
                pick(
                    "json_each(m.keywords_json) k \
                     WHERE lower(k.value) IN (SELECT value FROM json_each(?))",
                    "jsonb_array_elements_text(m.keywords_json::jsonb) AS k(value) \
                     WHERE lower(k.value COLLATE \"C\") IN \
                       (SELECT jsonb_array_elements_text(CAST(CAST(? AS TEXT) AS JSONB)))",
                )
            );
            let lowered: Vec<String> = list.iter().map(|k| k.to_ascii_lowercase()).collect();
            params.push(Value::Text(
                serde_json::to_string(&lowered).unwrap_or_else(|_| "[]".into()),
            ));
        }
        Some((sql, params))
    }

    /// How complete and fresh each account `search` covers is: its searched
    /// folders, those never synced, their oldest and newest last sync, and
    /// the host's last recorded sync outcome.
    fn searched_accounts(
        &self,
        owner: &OwnerId,
        search: &StoreSearch<'_>,
    ) -> Result<Vec<crate::model::SearchedAccount>> {
        use wemailit_sql::Value;
        /// Folders, never synced, oldest and newest sync, messages stored,
        /// messages on the server (as last selected).
        type Counts = (i64, i64, Option<i64>, Option<i64>, i64, Option<i64>);
        let mut condition = String::new();
        let mut extra: Vec<Value> = Vec::new();
        if let Some(folder) = search.folder {
            condition.push_str(" AND f.id = ?");
            extra.push(Value::Integer(folder.0));
        }
        if !search.filters.folders.is_empty() {
            condition.push_str(sql::pick(
                &self.conn,
                " AND f.id IN (SELECT value FROM json_each(?))",
                " AND f.id = ANY(?)",
            ));
            extra.push(Value::IntList(
                search.filters.folders.iter().map(|f| f.0).collect(),
            ));
        } else if search.folder.is_none() {
            if let Some(scope) = search.scope {
                condition.push_str(" AND ");
                condition.push_str(FOLDER_SCOPE_SQL);
                condition.push_str(" = ?");
                extra.push(Value::Integer(scope.sql_value()));
            }
        }
        let query = format!(
            "SELECT COUNT(*), \
               COALESCE(SUM(CASE WHEN f.last_synced_at IS NULL THEN 1 ELSE 0 END), 0), \
               MIN(f.last_synced_at), MAX(f.last_synced_at), \
               CAST(COALESCE(SUM((SELECT COUNT(*) FROM messages m \
                                  WHERE m.folder_id = f.id)), 0) AS BIGINT), \
               CAST(SUM(f.server_messages) AS BIGINT) \
             FROM folders f JOIN accounts a ON a.id = f.account_id \
             WHERE f.account_id = ? AND a.owner = ? AND f.selectable = 1{condition}"
        );
        let mut out = Vec::with_capacity(search.accounts.len());
        for &account in search.accounts {
            let mut params = vec![
                Value::Integer(account.0),
                Value::Text(owner.as_str().to_owned()),
            ];
            params.extend(extra.iter().cloned());
            let (folders, unsynced, oldest, newest, stored, on_server): Counts =
                self.conn.prepare_cached(&query)?.query_row(params, |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?;
            out.push(crate::model::SearchedAccount {
                account_id: account,
                folders: u32::try_from(folders).unwrap_or(u32::MAX),
                unsynced_folders: u32::try_from(unsynced).unwrap_or(u32::MAX),
                synced_up_to: oldest,
                last_synced: newest,
                stored_messages: u64::try_from(stored).unwrap_or(0),
                server_messages: on_server.and_then(|n| u64::try_from(n).ok()),
                outcome: self.sync_outcome(owner, account)?,
            });
        }
        Ok(out)
    }

    fn search_now(&self, owner: &OwnerId, search: &StoreSearch<'_>) -> Result<SearchPage> {
        let empty = |accounts| SearchPage {
            items: Vec::new(),
            total: 0,
            paging: search.paging,
            accounts,
        };
        if search.accounts.is_empty() {
            return Ok(empty(Vec::new()));
        }
        // PostgreSQL's watch thread polls; a statement that ends before it
        // looks is not stopped, so the deadline and the flag are also checked
        // between statements (on SQLite the progress handler sees both).
        let stop = || {
            if self.conn.watch_expired() {
                Err(Error::Timeout("searching the stored mail"))
            } else if search
                .cancel
                .as_ref()
                .is_some_and(|f| f.load(Ordering::Relaxed))
            {
                Err(SEARCH_CANCELLED)
            } else {
                Ok(())
            }
        };
        stop()?;
        let searched = self.searched_accounts(owner, search)?;
        stop()?;
        // An integer list: a JSON array for `json_each` on SQLite, a
        // `bigint[]` for `= ANY` on PostgreSQL.
        let accounts: Vec<i64> = search.accounts.iter().map(|a| a.0).collect();
        let Some((hits, params)) = self.search_hits(owner, search, &accounts) else {
            return Ok(empty(searched));
        };
        let total: i64 = self
            .conn
            .prepare_cached(&format!("SELECT COUNT(DISTINCT m.conversation_id) {hits}"))?
            .query_row(params.clone(), |r| r.get(0))?;
        stop()?;
        // Each conversation once, with the account and folder of its newest
        // matching message (then the highest id), and how many of its
        // messages in that folder's scope match; newest (or oldest) first.
        let order = match search.sort {
            crate::model::SearchSort::Newest => "latest DESC NULLS LAST, conversation_id DESC",
            crate::model::SearchSort::Oldest => "latest ASC NULLS LAST, conversation_id ASC",
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT conversation_id, account_id, folder_id, scope, matched FROM ( \
               SELECT m.conversation_id, m.account_id, m.folder_id, \
                 {FOLDER_SCOPE_SQL} AS scope, \
                 ROW_NUMBER() OVER (PARTITION BY m.conversation_id \
                   ORDER BY COALESCE(m.date, m.internal_date) DESC NULLS LAST, m.id DESC) AS n, \
                 COUNT(*) OVER (PARTITION BY m.conversation_id, {FOLDER_SCOPE_SQL}) AS matched, \
                 MAX(COALESCE(m.date, m.internal_date)) \
                   OVER (PARTITION BY m.conversation_id) AS latest \
               {hits}) hit \
             WHERE n = 1 \
             ORDER BY {order} \
             LIMIT ? OFFSET ?"
        ))?;
        let mut page_params = params;
        page_params.push(wemailit_sql::Value::Integer(i64::from(search.paging.limit)));
        page_params.push(wemailit_sql::Value::Integer(i64::from(
            search.paging.offset,
        )));
        let rows = stmt.query_map(page_params, |r| {
            Ok((
                ConversationId(r.get(0)?),
                AccountId(r.get(1)?),
                FolderId(r.get(2)?),
                r.get::<i64>(3)?,
                r.get::<i64>(4)?,
            ))
        })?;
        let rows: Vec<_> = rows.collect::<SqlResult<_>>()?;
        let mut items = Vec::with_capacity(rows.len());
        for (id, account_id, folder_id, scope, matched) in rows {
            stop()?;
            let mut conversation = self.conversation_summary(id, scope)?;
            conversation.keywords = self
                .folder_keywords(folder_id, &[id])?
                .remove(&id)
                .unwrap_or_default();
            let folder_count: i64 = self
                .conn
                .prepare_cached(&format!(
                    "SELECT COUNT(DISTINCT m.folder_id) FROM messages m \
                     JOIN folders f ON f.id = m.folder_id \
                     WHERE m.conversation_id = ?1 AND {FOLDER_SCOPE_SQL} = ?2"
                ))?
                .query_row(params![id.0, scope], |r| r.get(0))?;
            items.push(SearchResult {
                account_id,
                folder_id,
                conversation,
                matched_messages: u32::try_from(matched).unwrap_or(u32::MAX),
                folder_count: u32::try_from(folder_count).unwrap_or(u32::MAX),
            });
        }
        Ok(SearchPage {
            items,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            paging: search.paging,
            accounts: searched,
        })
    }

    /// A conversation as a folder listing shows it, over folders of `scope`
    /// (without its keywords: they belong to one folder).
    fn conversation_summary(&self, id: ConversationId, scope: i64) -> Result<ConversationSummary> {
        let (message_count, unread_count, flagged, has_attachments, latest_date, marks) = self
            .conn
            .prepare_cached(&format!(
                "SELECT COUNT(*), COALESCE(SUM(CASE WHEN m.seen = 0 THEN 1 ELSE 0 END), 0), \
                   COALESCE(MAX(m.flagged), 0), \
                   COALESCE(MAX(m.has_attachments), 0), MAX(COALESCE(m.date, m.internal_date)), \
                   COALESCE(MAX(m.answered), 0), COALESCE(MAX({forwarded}), 0) \
                 FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE m.conversation_id = ?1 AND {FOLDER_SCOPE_SQL} = ?2",
                forwarded = sql::forwarded(&self.conn),
            ))?
            .query_row(params![id.0, scope], |r| {
                Ok((
                    u32_col(r, 0)?,
                    u32_col(r, 1)?,
                    r.get::<bool>(2)?,
                    r.get::<bool>(3)?,
                    r.get::<Option<i64>>(4)?,
                    (r.get::<bool>(5)?, r.get::<bool>(6)?),
                ))
            })?;
        let (subject, snippet, participants) = self.summary_parts(id, scope)?;
        let (answered, forwarded) = marks;
        Ok(ConversationSummary {
            id,
            subject,
            participants,
            message_count,
            unread_count,
            flagged,
            answered,
            forwarded,
            has_attachments,
            latest_date,
            snippet,
            keywords: Vec::new(),
            draft: None,
        })
    }

    /// Subject (oldest message with one), snippet (newest message with one) and up to
    /// five senders (newest first) of a conversation, from messages in folders of
    /// `scope` only. Reads just those columns, and a bounded number of rows.
    fn summary_parts(
        &self,
        id: ConversationId,
        scope: i64,
    ) -> Result<(Option<String>, Option<String>, Vec<EmailAddress>)> {
        const FROM: &str = "FROM messages m JOIN folders f ON f.id = m.folder_id";
        const OLDEST_FIRST: &str = "COALESCE(m.date, m.internal_date) IS NULL, \
             COALESCE(m.date, m.internal_date), m.id";
        const NEWEST_FIRST: &str = "COALESCE(m.date, m.internal_date) IS NULL DESC, \
             COALESCE(m.date, m.internal_date) DESC, m.id DESC";
        let subject: Option<String> = self
            .conn
            .prepare_cached(&format!(
                "SELECT m.subject {FROM} WHERE m.conversation_id = ?1 AND \
                 {FOLDER_SCOPE_SQL} = ?2 AND m.subject IS NOT NULL \
                 ORDER BY {OLDEST_FIRST} LIMIT 1"
            ))?
            .query_row(params![id.0, scope], |r| r.get(0))
            .optional()?;
        let snippet: Option<String> = self
            .conn
            .prepare_cached(&format!(
                "SELECT m.snippet {FROM} WHERE m.conversation_id = ?1 AND \
                 {FOLDER_SCOPE_SQL} = ?2 AND m.snippet IS NOT NULL \
                 ORDER BY {NEWEST_FIRST} LIMIT 1"
            ))?
            .query_row(params![id.0, scope], |r| r.get(0))
            .optional()?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.from_json {FROM} WHERE m.conversation_id = ?1 AND \
             {FOLDER_SCOPE_SQL} = ?2 ORDER BY {NEWEST_FIRST} LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![id.0, scope, PARTICIPANT_ROWS], |r| {
            from_json::<Vec<EmailAddress>>(&r.get::<String>(0)?)
        })?;
        let mut participants: Vec<EmailAddress> = Vec::new();
        for from in rows {
            for a in from? {
                if participants.len() < 5
                    && !participants
                        .iter()
                        .any(|p| p.address.eq_ignore_ascii_case(&a.address))
                {
                    participants.push(a);
                }
            }
        }
        Ok((subject, snippet, participants))
    }

    fn conversation_messages(
        &self,
        id: ConversationId,
        account: i64,
    ) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {MESSAGE_COLUMNS} FROM messages m \
             WHERE m.conversation_id = ?1 AND m.account_id = ?2 \
             ORDER BY COALESCE(m.date, m.internal_date) IS NULL, \
               COALESCE(m.date, m.internal_date), m.id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![id.0, account], message_from_row)?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The conversation `id` if its account belongs to `owner`.
    pub fn conversation(
        &self,
        owner: &OwnerId,
        id: ConversationId,
    ) -> Result<Option<Conversation>> {
        let account: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT c.account_id FROM conversations c JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ?1 AND a.owner = ?2",
            )?
            .query_row(params![id.0, owner.as_str()], |r| r.get(0))
            .optional()?;
        let Some(account) = account else {
            return Ok(None);
        };
        Ok(Some(Conversation {
            id,
            account_id: AccountId(account),
            messages: self.conversation_messages(id, account)?,
        }))
    }
}

/// Updates flags of an existing message. Returns whether the message exists.
fn update_flags_tx(
    tx: &Conn,
    folder: FolderId,
    uid: u32,
    flags: &MessageFlags,
    modseq: Option<u64>,
) -> Result<bool> {
    let n = tx.execute(
        "UPDATE messages SET seen = ?3, answered = ?4, flagged = ?5, deleted = ?6, draft = ?7, \
           keywords_json = ?8, modseq = COALESCE(?9, modseq) \
         WHERE folder_id = ?1 AND uid = ?2",
        params![
            folder.0,
            uid,
            flags.seen,
            flags.answered,
            flags.flagged,
            flags.deleted,
            flags.draft,
            keywords_json(&flags.keywords)?,
            modseq_to_sql(modseq)?,
        ],
    )?;
    Ok(n > 0)
}

/// The account's own address, lower-case (empty if unknown).
fn own_address(tx: &Conn, account: AccountId) -> Result<String> {
    let json: Option<String> = tx
        .query_row(
            "SELECT config_json FROM accounts WHERE id = ?1",
            [account.0],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json
        .and_then(|j| serde_json::from_str::<AccountConfig>(&j).ok())
        .map_or_default(|c| c.email.trim().to_lowercase()))
}

/// Whether a conversation may take a message of `scope` with the normalised
/// subject `subject_key`: same subject, and all its messages in folders of that
/// scope.
fn conversation_accepts(
    tx: &Conn,
    conversation: i64,
    scope: ThreadScope,
    subject_key: &str,
) -> Result<bool> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT c.subject_key = ?2 AND NOT EXISTS \
           (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
            WHERE m.conversation_id = c.id AND {FOLDER_SCOPE_SQL} != ?3) \
         FROM conversations c WHERE c.id = ?1"
    ))?;
    Ok(stmt
        .query_row(params![conversation, subject_key, scope.sql_value()], |r| {
            r.get::<bool>(0)
        })
        .optional()?
        .unwrap_or(false))
}

/// Whether a new message shares a participant with a conversation (ignoring the
/// account's own address): its sender, or for the account's own messages one of
/// its recipients, appears as sender or recipient in the conversation.
fn shares_participant(tx: &Conn, conversation: i64, own: &str, m: &NewMessage) -> Result<bool> {
    let lower = |a: &EmailAddress| a.address.trim().to_lowercase();
    let from_self = m.from.iter().any(|a| !own.is_empty() && lower(a) == own);
    let wanted: BTreeSet<String> = if from_self {
        m.to.iter().chain(&m.cc).map(lower).collect()
    } else {
        m.from.iter().map(lower).collect()
    };
    let wanted: BTreeSet<String> = wanted
        .into_iter()
        .filter(|a| !a.is_empty() && a != own)
        .collect();
    if wanted.is_empty() {
        return Ok(false);
    }
    let mut stmt = tx.prepare_cached(
        "SELECT from_json, to_json, cc_json FROM messages WHERE conversation_id = ?1 \
         ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![conversation, PARTICIPANT_CHECK_ROWS], |r| {
        Ok((
            r.get::<String>(0)?,
            r.get::<String>(1)?,
            r.get::<String>(2)?,
        ))
    })?;
    for row in rows {
        let (from, to, cc) = row?;
        for json in [from, to, cc] {
            let list: Vec<EmailAddress> = from_json(&json)?;
            if list.iter().any(|a| wanted.contains(&lower(a))) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Finds or creates the conversation for a new message (see [`crate::thread`]),
/// merging conversations the message connects. Only conversations of the same
/// [`ThreadScope`] and normalised subject are joined.
fn assign_conversation(
    tx: &Conn,
    account: AccountId,
    scope: ThreadScope,
    own: &str,
    m: &NewMessage,
) -> Result<ConversationId> {
    let parents: BTreeSet<&str> = m
        .references
        .iter()
        .chain(&m.in_reply_to)
        .map(String::as_str)
        .collect();
    let mut keys: BTreeSet<&str> = parents.clone();
    if let Some(own) = &m.message_id_header {
        keys.insert(own);
    }

    let mut found: BTreeSet<i64> = BTreeSet::new();
    {
        let mut by_id = tx.prepare_cached(
            "SELECT DISTINCT conversation_id FROM messages \
             WHERE account_id = ?1 AND message_id_header = ?2",
        )?;
        let mut by_ref = tx.prepare_cached(
            "SELECT DISTINCT m.conversation_id FROM message_refs r \
             JOIN messages m ON m.id = r.message_id WHERE r.account_id = ?1 AND r.ref = ?2",
        )?;
        for key in &keys {
            for stmt in [&mut by_id, &mut by_ref] {
                let rows = stmt.query_map(params![account.0, key], |r| r.get::<i64>(0))?;
                for id in rows {
                    found.insert(id?);
                }
            }
        }
    }

    // A referenced or forged Message-ID alone is not enough: the conversation must
    // have the same subject and live in folders of the same scope.
    let subject = normalize_subject(m.subject.as_deref().unwrap_or(""));
    // What the index takes of it (all of it on SQLite, see `sql::index_key`).
    let subject_key = sql::index_key(tx, &subject.key);
    let mut found: BTreeSet<i64> = {
        let mut accepted = BTreeSet::new();
        for id in found {
            if conversation_accepts(tx, id, scope, subject_key)? {
                accepted.insert(id);
            }
        }
        accepted
    };
    if found.is_empty() && parents.is_empty() && subject.had_prefix && !subject_key.is_empty() {
        let candidates: Vec<i64> = {
            let mut stmt = tx.prepare_cached(
                "SELECT id FROM conversations WHERE account_id = ?1 AND subject_key = ?2 \
                 ORDER BY id DESC LIMIT ?3",
            )?;
            let rows = stmt
                .query_map(params![account.0, subject_key, SUBJECT_CANDIDATES], |r| {
                    r.get(0)
                })?;
            rows.collect::<SqlResult<_>>()?
        };
        for id in candidates {
            if conversation_accepts(tx, id, scope, subject_key)?
                && shares_participant(tx, id, own, m)?
            {
                found.insert(id);
                break;
            }
        }
    }

    if found.is_empty() {
        return Ok(ConversationId(tx.query_row(
            "INSERT INTO conversations (account_id, subject_key) VALUES (?1, ?2) RETURNING id",
            params![account.0, subject_key],
            |r| r.get(0),
        )?));
    }
    let keep = best_match(tx, account, m, &found)?;
    // Merging is permanent, and anyone can reference any Message-ID: one message
    // only merges existing conversations if its sender takes part in all of them.
    // Otherwise it joins the best match and the others stay apart.
    if found.len() > 1 && shares_participant(tx, keep, own, m)? {
        for &other in found.iter().filter(|&&c| c != keep) {
            if !shares_participant(tx, other, own, m)? {
                continue;
            }
            tx.execute(
                "UPDATE messages SET conversation_id = ?1 WHERE conversation_id = ?2",
                params![keep, other],
            )?;
            tx.execute("DELETE FROM conversations WHERE id = ?1", [other])?;
        }
    }
    Ok(ConversationId(keep))
}

/// Of the (non-empty) candidate conversations, the one a new message belongs to
/// most: the one holding its direct parent (`In-Reply-To`, then `References` from
/// the closest ancestor back), else one holding a reply to it, else the newest.
fn best_match(tx: &Conn, account: AccountId, m: &NewMessage, found: &BTreeSet<i64>) -> Result<i64> {
    let mut by_id = tx.prepare_cached(
        "SELECT conversation_id FROM messages WHERE account_id = ?1 AND message_id_header = ?2 \
         ORDER BY id DESC",
    )?;
    for parent in m.in_reply_to.iter().chain(m.references.iter().rev()) {
        let rows = by_id.query_map(params![account.0, parent], |r| r.get::<i64>(0))?;
        for conversation in rows {
            let conversation = conversation?;
            if found.contains(&conversation) {
                return Ok(conversation);
            }
        }
    }
    if let Some(own_id) = &m.message_id_header {
        let mut by_ref = tx.prepare_cached(
            "SELECT m.conversation_id FROM message_refs r JOIN messages m ON m.id = r.message_id \
             WHERE r.account_id = ?1 AND r.ref = ?2 ORDER BY m.id DESC",
        )?;
        let rows = by_ref.query_map(params![account.0, own_id], |r| r.get::<i64>(0))?;
        for conversation in rows {
            let conversation = conversation?;
            if found.contains(&conversation) {
                return Ok(conversation);
            }
        }
    }
    found
        .last()
        .copied()
        .ok_or_else(|| Error::Internal("no candidate conversation".into()))
}

/// Deletes the least recently used cached bodies of `account` (never `keep`) until
/// the total is at most `quota` bytes.
fn evict_bodies(
    tx: &wemailit_sql::Tx<'_>,
    account: AccountId,
    quota: u64,
    keep: MessageId,
) -> Result<()> {
    let total: i64 = tx.query_row(
        "SELECT COALESCE(SUM(size), 0) FROM message_bodies WHERE account_id = ?1",
        [account.0],
        |r| r.get(0),
    )?;
    let mut excess = u64::try_from(total).unwrap_or(0).saturating_sub(quota);
    if excess == 0 {
        return Ok(());
    }
    let mut victims = Vec::new();
    // Reads only as many of the oldest bodies as must go.
    tx.query_until(
        "SELECT message_id, size FROM message_bodies \
         WHERE account_id = ?1 AND message_id != ?2 ORDER BY used_at, message_id",
        params![account.0, keep.0],
        |row| {
            let (id, size): (i64, i64) = (row.get(0)?, row.get(1)?);
            victims.push(id);
            excess = excess.saturating_sub(u64::try_from(size).unwrap_or(0));
            Ok(if excess > 0 {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            })
        },
    )?;
    let mut delete = tx.prepare_cached("DELETE FROM message_bodies WHERE message_id = ?1")?;
    for id in &victims {
        delete.execute([id])?;
    }
    drop(delete);
    // Their body text leaves the search index (SQLite: a trigger).
    sql::refresh_search(tx, &victims)?;
    Ok(())
}

fn delete_empty_conversations(tx: &Conn, account: AccountId) -> Result<()> {
    tx.execute(
        "DELETE FROM conversations WHERE account_id = ?1 AND NOT EXISTS \
           (SELECT 1 FROM messages m WHERE m.conversation_id = conversations.id)",
        [account.0],
    )?;
    Ok(())
}

#[cfg(test)]
mod dav_gone_calendar_tests;
#[cfg(test)]
mod dav_gone_tests;
#[cfg(test)]
mod pictures_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tag_list_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(all(test, feature = "postgres"))]
pub(crate) use test_support::test_engines_on_postgres;
#[cfg(test)]
mod tests;
