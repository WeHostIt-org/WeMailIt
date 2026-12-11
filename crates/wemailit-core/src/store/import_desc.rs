//! What the server's import of an old SQLite mail store (`mail.db`) into
//! PostgreSQL needs from the engine (feature `postgres`; the desktop app
//! never compiles it). The engine owns its schema, so the description of its
//! tables lives here, next to both schemas, and a test proves it matches
//! them column by column (`the_table_list_matches_both_schemas`).
//!
//! The import itself (copying the file, the hostile-file defences, the one
//! PostgreSQL transaction, the rename) is `wemailit-server`'s `import::mail`.
//! What it takes from here:
//!
//! - [`TABLES`]: every table both stores have, parents before children,
//!   with each column in PostgreSQL's order and what it holds ([`Kind`]),
//!   which says how a value from SQLite becomes what the PostgreSQL store
//!   would have written itself;
//! - [`sqlite_migrations`]: the SQLite migrations as the engine ran them
//!   (for the reference schema an old file is compared with), and
//!   [`import_sqlite_migrations`]: the same without the SQLite search index
//!   (`message_search`, its view and triggers), which the import never
//!   reads: the search documents are written anew ([`rebuild_search`]);
//! - [`baseline_tables`], [`baseline_indexes`], [`apply_later_migrations`],
//!   [`known_version`], [`migrate_lock_key`] and [`prepare_schema`]: the
//!   PostgreSQL schema, set up the way the engine sets it up;
//! - [`rebuild_search`]: the search documents of messages, exactly as the
//!   store writes them;
//! - [`clean_text`], [`clean_json`], [`index_key`] and [`index_key_list`]:
//!   the store's own rules for U+0000 and for keys longer than PostgreSQL
//!   indexes take.

use std::borrow::Cow;

use wemailit_sql::{Conn, Tx};

use super::{migrations, pg, pg_schema, sql};
use crate::error::Result;

/// What a column holds, and how a value from the old SQLite store becomes
/// the value the PostgreSQL store would have written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An integer (SQLite `INTEGER`, PostgreSQL `BIGINT`).
    Int,
    /// A yes/no value: 0 or 1 in both (PostgreSQL `SMALLINT` with a
    /// `CHECK`; see `pg_schema.rs`).
    Flag,
    /// Text. U+0000 becomes U+FFFD ([`clean_text`]), as the engine does
    /// where text from outside enters (PostgreSQL cannot keep U+0000).
    Text,
    /// JSON text the PostgreSQL store reads as `jsonb` or that the engine
    /// builds from cleaned text: as [`Kind::Text`], then the `\u0000`
    /// escapes cleaned too ([`clean_json`]).
    Json,
    /// Text kept in a B-tree index: cleaned as [`Kind::Text`], then cut to
    /// [`MAX_KEY_BYTES`] ([`index_key`]), where the PostgreSQL store cuts it.
    Key,
    /// A JSON list of message ids (`In-Reply-To`, `References`): cleaned as
    /// [`Kind::Json`], then each id cut as [`Kind::Key`]
    /// ([`index_key_list`]).
    KeyList,
    /// Bytes (SQLite `BLOB`, PostgreSQL `BYTEA`).
    Blob,
    /// A PostgreSQL identity column `seq` that stands in for SQLite's
    /// `rowid` (the tables the store orders or trims by `rowid`): filled
    /// from the old row's `rowid`, so the order stays.
    Rowid,
}

/// One column of a [`Table`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// The column's name in PostgreSQL (and in SQLite, unless
    /// [`Kind::Rowid`]).
    pub name: &'static str,
    /// What it holds.
    pub kind: Kind,
}

/// One table of both stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Table {
    /// Its name in both.
    pub name: &'static str,
    /// Every column, in PostgreSQL's order.
    pub columns: &'static [Column],
    /// The columns that identify a row: the primary key, or every column
    /// for `message_refs`, which has none.
    pub key: &'static [&'static str],
    /// Identity columns (their sequences go past the loaded values).
    pub identity: &'static [&'static str],
    /// SQLite `AUTOINCREMENT`: `sqlite_sequence`'s high-water mark counts
    /// too, so ids of deleted rows are never handed out again.
    pub autoincrement: bool,
}

const fn c(name: &'static str, kind: Kind) -> Column {
    Column { name, kind }
}

use Kind::{Blob, Flag, Int, Json, Key, KeyList, Rowid, Text};

/// Every table of the mail store, parents before children (PostgreSQL
/// checks each foreign key as a row is loaded). Not listed: SQLite's search
/// index `message_search` (an FTS5 table, never copied) and PostgreSQL's
/// `message_search` (documents written anew, [`rebuild_search`]).
pub const TABLES: &[Table] = &[
    Table {
        name: "accounts",
        columns: &[
            c("id", Int),
            c("config_json", Text),
            c("created_at", Int),
            c("owner", Text),
            c("sync_outcome", Text),
            c("sync_outcome_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "folders",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("path", Text),
            c("name", Text),
            c("delimiter", Text),
            c("role", Text),
            c("selectable", Flag),
            c("uidvalidity", Int),
            c("uidnext", Int),
            c("highestmodseq", Int),
            c("last_synced_at", Int),
            // Migration 34 (PostgreSQL 13): the server's message count as a
            // sync last opened the folder.
            c("server_messages", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "conversations",
        columns: &[c("id", Int), c("account_id", Int), c("subject_key", Key)],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "messages",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("folder_id", Int),
            c("conversation_id", Int),
            c("uid", Int),
            c("modseq", Int),
            c("seen", Flag),
            c("answered", Flag),
            c("flagged", Flag),
            c("deleted", Flag),
            c("draft", Flag),
            c("keywords_json", Json),
            c("date", Int),
            c("internal_date", Int),
            c("subject", Text),
            c("from_json", Json),
            c("to_json", Json),
            c("cc_json", Json),
            c("message_id_header", Key),
            c("in_reply_to_json", KeyList),
            c("references_json", KeyList),
            c("size", Int),
            c("has_attachments", Flag),
            c("snippet", Text),
            c("has_invitation", Flag),
            // Migration 34 (PostgreSQL 13): attachment file names, one per
            // line, NULL while not known.
            c("attachment_names", Text),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "message_refs",
        columns: &[c("message_id", Int), c("account_id", Int), c("ref", Key)],
        key: &["message_id", "account_id", "ref"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "message_bodies",
        columns: &[
            c("message_id", Int),
            c("account_id", Int),
            c("raw", Blob),
            c("size", Int),
            c("fetched_at", Int),
            c("used_at", Int),
            c("search_text", Text),
        ],
        key: &["message_id"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "send_keys",
        columns: &[
            c("account_id", Int),
            c("key", Text),
            c("state", Text),
            c("report_json", Text),
            c("sent_copy_json", Text),
            c("created_at", Int),
            c("seq", Rowid),
        ],
        key: &["account_id", "key"],
        identity: &["seq"],
        autoincrement: false,
    },
    Table {
        name: "meta",
        columns: &[c("key", Text), c("value", Text)],
        key: &["key"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "dav_collections",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("kind", Text),
            c("host", Text),
            c("href", Text),
            c("href_key", Text),
            c("home", Text),
            c("display_name", Text),
            c("color", Text),
            c("ctag", Text),
            c("sync_token", Text),
            c("components", Text),
            c("read_only", Flag),
            c("shown", Flag),
            c("sync_supported", Flag),
            c("discovered_at", Int),
            c("last_synced_at", Int),
            c("item_count", Int),
            c("item_bytes", Int),
            c("sync_gen", Int),
            c("full_pending", Flag),
            c("shared", Flag),
            // Migration 28 (PostgreSQL 7): 0, or a subscription (1 shown,
            // 2 removed).
            c("subscribed", Int),
            // Migration 32 (PostgreSQL 11): when an address book or a
            // calendar no longer listed went (kept 30 days, hidden), NULL
            // while listed.
            c("gone_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "dav_items",
        columns: &[
            c("id", Int),
            c("collection_id", Int),
            c("account_id", Int),
            c("href", Text),
            c("href_key", Text),
            c("etag", Text),
            c("size", Int),
            c("last_seen", Int),
            c("seen_gen", Int),
            c("raw", Blob),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "contact_index",
        columns: &[
            c("item_id", Int),
            c("collection_id", Int),
            c("account_id", Int),
            c("is_group", Flag),
            c("name", Text),
            c("name_last_first", Text),
            c("first_email", Text),
            c("company", Text),
            c("sort_first", Text),
            c("sort_last", Text),
            c("letter_first", Text),
            c("letter_last", Text),
            c("name_key", Text),
            c("name_text", Text),
            c("search_text", Text),
            c("email_count", Int),
            c("uid_key", Text),
            c("member_count", Int),
            c("file_key", Text),
            c("readable", Flag),
            c("dup_name", Text),
            c("dup_phones", Text),
            c("dup_changed", Text),
        ],
        key: &["item_id"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "contact_emails",
        columns: &[
            c("item_id", Int),
            c("account_id", Int),
            c("address_key", Text),
            c("address", Text),
            c("position", Int),
            c("label_kind", Text),
            c("label_custom", Text),
            c("search", Text),
        ],
        key: &["item_id", "address_key"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "contact_members",
        columns: &[
            c("item_id", Int),
            c("position", Int),
            c("uid_key", Text),
            c("address", Text),
            c("file_key", Text),
            c("name", Text),
        ],
        key: &["item_id", "position"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "recent_recipients",
        columns: &[
            c("account_id", Int),
            c("host", Text),
            c("address_key", Text),
            c("address", Text),
            c("name", Text),
            c("last_sent_at", Int),
            c("seq", Rowid),
        ],
        key: &["account_id", "address_key"],
        identity: &["seq"],
        autoincrement: false,
    },
    Table {
        name: "calendar_events",
        columns: &[
            c("id", Int),
            c("item_id", Int),
            c("collection_id", Int),
            c("account_id", Int),
            c("span_start", Int),
            c("span_end", Int),
            c("data", Json),
            c("details", Json),
            c("event_key", Text),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "dav_consent",
        columns: &[c("owner", Text), c("kind", Text), c("at", Int)],
        key: &["owner", "kind"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "contact_deleted",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("collection_id", Int),
            c("book_name", Text),
            c("href", Text),
            c("name", Text),
            c("email", Text),
            c("raw", Blob),
            c("size", Int),
            c("deleted_at", Int),
            // Migration 24 (PostgreSQL 3).
            c("is_list", Flag),
            // Migration 26 (PostgreSQL 5): a merge's journal. Carried as
            // they are: a merge left half done keeps its Try Again and Undo
            // after the upgrade.
            c("merge_of", Int),
            c("merge_role", Int),
            c("copy_etag", Text),
            c("merge_etag", Text),
            c("merge_body", Blob),
            c("merge_done", Flag),
            c("merge_tried", Flag),
            c("merge_busy", Text),
            c("merge_busy_at", Int),
            c("merge_undo", Flag),
            c("merge_skipped", Text),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "calendar_deleted",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("collection_id", Int),
            c("calendar_name", Text),
            c("href", Text),
            c("summary", Text),
            c("start", Int),
            c("all_day", Flag),
            c("start_date", Text),
            c("raw", Blob),
            c("size", Int),
            c("deleted_at", Int),
            c("origin_href", Text),
            c("origin_key", Text),
            c("meeting", Text),
            c("origin_frame", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "calendar_settings",
        columns: &[c("owner", Text), c("settings", Text), c("updated_at", Int)],
        key: &["owner"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "calendar_reminders",
        columns: &[
            c("owner", Text),
            c("event_id", Int),
            c("occurrence", Int),
            c("starts_at", Int),
            c("dismissed", Flag),
            c("snoozed_until", Int),
            c("seq", Rowid),
        ],
        key: &["owner", "event_id", "occurrence"],
        identity: &["seq"],
        autoincrement: false,
    },
    Table {
        name: "draft_folders",
        columns: &[c("account_id", Int), c("folder_path", Text)],
        key: &["account_id"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "draft_copies",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("draft_id", Text),
            c("message_id", Text),
            c("folder_path", Text),
            c("uidvalidity", Int),
            c("uid", Int),
            c("revision", Int),
            c("remove", Flag),
            c("created_at", Int),
            c("state", Int),
            c("size", Int),
            c("sent", Text),
            c("alone", Flag),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
    },
    Table {
        name: "draft_sent_copies",
        columns: &[
            c("account_id", Int),
            c("draft_message_id", Text),
            c("sent_message_id", Text),
            c("raw", Blob),
            c("created_at", Int),
            c("seq", Rowid),
        ],
        key: &["account_id", "draft_message_id", "sent_message_id"],
        identity: &["seq"],
        autoincrement: false,
    },
    // Migration 23 (PostgreSQL 2): the senders whose pictures load.
    Table {
        name: "image_senders",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("address_key", Text),
            c("address", Text),
            c("added_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 24 (PostgreSQL 3): a list's card before a change, for Undo.
    // Copied like every other table: the rows are few (at most
    // `MAX_LIST_UNDO_PER_ACCOUNT` per account), the engine only offers
    // those younger than `LIST_UNDO_SECS` (so the ones an import brings over
    // are normally past it and do nothing) and drops the old ones at its
    // next change; leaving them out would make this the one table whose
    // rows are not all carried and checked.
    Table {
        name: "contact_list_undo",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("collection_id", Int),
            c("href", Text),
            c("raw", Blob),
            c("etag", Text),
            c("made_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 25 (PostgreSQL 4): moves of an event to another calendar.
    // Carried as they are: a move the old server left half done (or
    // 'running' under its own `boot`, which never matches this program's)
    // must still show as Half Done, with its choices, after the upgrade.
    Table {
        name: "calendar_transfers",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("from_calendar", Int),
            c("from_href", Text),
            c("from_etag", Text),
            c("event_key", Text),
            c("summary", Text),
            c("to_account_id", Int),
            c("to_host", Text),
            c("to_calendar", Int),
            c("to_href", Text),
            c("sent", Blob),
            c("way", Text),
            c("state", Text),
            c("reason", Text),
            c("deleted_copy", Int),
            c("boot", Text),
            c("started_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 26 (PostgreSQL 5): pairs marked Not The Same Person.
    Table {
        name: "contact_not_same",
        columns: &[
            c("id", Int),
            c("account_id", Int),
            c("host", Text),
            c("key_a", Text),
            c("key_b", Text),
            c("made_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 28 (PostgreSQL 7): calendars subscribed by address. Carried
    // as they are; the events are read again at the next refresh.
    Table {
        name: "calendar_subscriptions",
        columns: &[
            c("collection_id", Int),
            c("account_id", Int),
            c("address", Text),
            c("feed_host", Text),
            c("refresh_secs", Int),
            c("created_at", Int),
            c("last_attempt_at", Int),
            c("fetched_at", Int),
            c("failing_since", Int),
            c("problem", Text),
            c("next_due_at", Int),
            c("removed_at", Int),
            c("etag", Text),
            c("last_modified", Text),
            c("left_out", Int),
            // Migration 29 (PostgreSQL 8): the back-off of a failing one.
            c("failures", Int),
            c("not_before", Int),
        ],
        key: &["collection_id"],
        identity: &[],
        autoincrement: false,
    },
    // Migration 31 (PostgreSQL 10): the desktop app's tag list. Carried as
    // it is (an old server store never has rows in it).
    Table {
        name: "tag_list",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("name", Text),
            c("color", Text),
            c("keyword", Text),
            c("created_at", Int),
            c("updated_at", Int),
            c("removed_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 33 (PostgreSQL 12): signatures and templates. Carried as
    // they are (an old server store never has rows in them).
    Table {
        name: "signatures",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("name", Text),
            c("format", Text),
            c("body", Text),
            c("created_at", Int),
            c("updated_at", Int),
            c("removed_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "signature_pictures",
        columns: &[
            c("id", Int),
            c("signature_id", Int),
            c("content_id", Text),
            c("content_type", Text),
            c("filename", Text),
            c("data", Blob),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "signature_defaults",
        columns: &[
            c("account_id", Int),
            c("address", Text),
            c("new_signature_id", Int),
            c("replies_signature_id", Int),
        ],
        key: &["account_id", "address"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "signature_settings",
        columns: &[c("owner", Text), c("dash_line", Int)],
        key: &["owner"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "templates",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("name", Text),
            c("account_id", Int),
            c("subject", Text),
            c("html", Text),
            c("created_at", Int),
            c("updated_at", Int),
            c("removed_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "template_files",
        columns: &[
            c("id", Int),
            c("template_id", Int),
            c("position", Int),
            c("filename", Text),
            c("content_type", Text),
            c("content_id", Text),
            c("size", Int),
            c("data", Blob),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 35 (PostgreSQL 14): saved searches. Carried as they are.
    Table {
        name: "saved_searches",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("name", Text),
            c("query_json", Text),
            c("created_at", Int),
            c("updated_at", Int),
            c("removed_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    // Migration 36 (PostgreSQL 15): Send Later and Snooze. Carried as they
    // are (an old server store never has rows in them).
    Table {
        name: "scheduled_sends",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("account_id", Int),
            c("message_id", Int),
            c("draft_id", Text),
            c("revision", Int),
            c("send_at", Int),
            c("time_zone", Text),
            c("state", Text),
            c("problem", Text),
            c("attempts", Int),
            c("next_try_at", Int),
            c("claim", Text),
            c("claimed_at", Int),
            c("sent_at", Int),
            c("refused", Text),
            c("host_scope", Text),
            c("handed_at", Int),
            c("created_at", Int),
            c("updated_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "snoozes",
        columns: &[
            c("id", Int),
            c("owner", Text),
            c("account_id", Int),
            c("origin_path", Text),
            c("wake_at", Int),
            c("time_zone", Text),
            c("state", Text),
            c("woke_because", Text),
            c("woke_at", Int),
            c("back_path", Text),
            c("claim", Text),
            c("claimed_at", Int),
            c("host_scope", Text),
            c("snoozed_path", Text),
            c("reply_checked_at", Int),
            c("created_at", Int),
            c("updated_at", Int),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
    },
    Table {
        name: "snoozed_messages",
        columns: &[c("snooze_id", Int), c("message_id_header", Text)],
        key: &["snooze_id", "message_id_header"],
        identity: &[],
        autoincrement: false,
    },
    Table {
        name: "snoozed_folders",
        columns: &[c("account_id", Int), c("path", Text)],
        key: &["account_id"],
        identity: &[],
        autoincrement: false,
    },
];

/// PostgreSQL's search table: not in [`TABLES`], its rows are written by
/// [`rebuild_search`], one per message.
pub const SEARCH_TABLE: &str = "message_search";

/// Whether `name` belongs to SQLite's search index (migrations 4 and 5): the
/// FTS5 table `message_search`, its own tables (`message_search_data`,
/// `_idx`, `_config`, `_docsize`, `_content`), its source view
/// `message_search_source` or its six `message_search_*` triggers. An old
/// file holds them exactly as the engine made them; the import never reads
/// any of them.
pub fn is_sqlite_search_object(name: &str) -> bool {
    name == "message_search" || name.starts_with("message_search_")
}

/// The most bytes PostgreSQL's store keeps of a text in a B-tree index
/// ([`Kind::Key`]).
pub const MAX_KEY_BYTES: usize = sql::PG_MAX_KEY_BYTES;

/// The most bytes of a text that is a whole key of a PostgreSQL B-tree index
/// and is not cut ([`INDEXED_TEXT_COLUMNS`]): what the engine keeps of such
/// a value on both back ends now. A B-tree entry holds at most about 2,700
/// bytes on 8 KiB pages (`index row size exceeds btree maximum`), less the
/// key's other columns; a value that does not compress fails above it. An
/// old SQLite store may hold longer ones (an engine before this limit kept
/// DAV hrefs up to 4,096 bytes and folder paths of any length): the import
/// refuses such a row by name.
pub const MAX_INDEXED_TEXT_BYTES: usize = super::MAX_INDEXED_TEXT_BYTES;

/// The text columns (`Text`, never cut) that are a whole key of a B-tree
/// index in PostgreSQL, as (table, column): each value must be at most
/// [`MAX_INDEXED_TEXT_BYTES`] (tested against the PostgreSQL schema:
/// `the_indexed_text_columns_are_listed`). Most are short by the engine's
/// own rules (owner ids, kinds, 32-character keys, uid and file keys of at
/// most 255 characters, message ids); the long ones the engine now limits
/// are folder paths, DAV hrefs, address keys and name keys.
pub const INDEXED_TEXT_COLUMNS: &[(&str, &str)] = &[
    ("accounts", "owner"),
    ("calendar_events", "event_key"),
    ("calendar_reminders", "owner"),
    ("calendar_settings", "owner"),
    // A DAV href (`MAX_HREF_BYTES`), in `calendar_transfers_one_open`.
    ("calendar_transfers", "from_href"),
    ("contact_emails", "address_key"),
    ("contact_index", "file_key"),
    ("contact_index", "name_key"),
    ("contact_index", "uid_key"),
    ("contact_not_same", "key_a"),
    ("contact_not_same", "key_b"),
    ("dav_collections", "href_key"),
    ("dav_collections", "kind"),
    ("dav_consent", "kind"),
    ("dav_consent", "owner"),
    ("dav_items", "href_key"),
    ("draft_copies", "draft_id"),
    ("draft_copies", "message_id"),
    ("draft_sent_copies", "draft_message_id"),
    ("draft_sent_copies", "sent_message_id"),
    ("folders", "path"),
    ("image_senders", "address_key"),
    ("meta", "key"),
    ("recent_recipients", "address_key"),
    // An owner id, as `accounts.owner`.
    ("saved_searches", "owner"),
    // Owner ids, kinds and 32-character draft ids (Send Later and Snooze).
    ("scheduled_sends", "draft_id"),
    ("scheduled_sends", "owner"),
    ("scheduled_sends", "state"),
    ("send_keys", "key"),
    // A sending address (empty for now, D3), and a Content-ID of 42
    // characters (`new_content_id_ok`).
    ("signature_defaults", "address"),
    ("signature_pictures", "content_id"),
    // Owner ids, as `accounts.owner`.
    ("signature_settings", "owner"),
    ("signatures", "owner"),
    // A Message-ID header, kept to at most 998 bytes (`store/later.rs`).
    ("snoozed_messages", "message_id_header"),
    ("snoozes", "owner"),
    ("snoozes", "state"),
    ("tag_list", "owner"),
    ("templates", "owner"),
];

/// The largest value the engine stores: a cached message body is at most
/// `limits.max_body_size`, which may be set up to the IMAP client's
/// response limit (256 MiB).
pub const MAX_VALUE_BYTES: usize = crate::imap::conn::MAX_RESPONSE;

/// The most bytes a text holding a message's body text or an event may have
/// (`message_bodies.search_text`, `calendar_events.data` and `details`): the
/// IMAP reader's line limit. The engine keeps far less (64 KiB of body text).
pub const MAX_LARGE_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes a text from a message's header may have (its subject and
/// address lists, a send report): enough for a message to thousands of
/// people.
pub const MAX_HEADER_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// The most bytes any other text may have: ids, keys, names, addresses,
/// paths, settings, lists of message ids.
pub const MAX_SMALL_TEXT_BYTES: usize = 1024 * 1024;

/// The most bytes one value of `column` in `table` may have in an old file:
/// [`MAX_VALUE_BYTES`] only for the columns that hold raw messages, bodies,
/// cards and events (`Blob`), less for text by what it holds. A larger value
/// refuses the file: the engine never wrote one, and a crafted one would
/// make the import hold it (and what is made from it) in memory.
pub fn value_limit(table: &str, column: &Column) -> usize {
    match (table, column.name, column.kind) {
        (_, _, Blob) => MAX_VALUE_BYTES,
        (_, _, Int | Flag | Rowid) => 0,
        ("message_bodies", "search_text", _) | ("calendar_events", "data" | "details", _) => {
            MAX_LARGE_TEXT_BYTES
        }
        ("messages", "subject" | "from_json" | "to_json" | "cc_json", _)
        | ("send_keys", "report_json" | "sent_copy_json", _) => MAX_HEADER_TEXT_BYTES,
        _ => MAX_SMALL_TEXT_BYTES,
    }
}

/// The engine's SQLite migrations, as it ran them (`PRAGMA user_version` is
/// their count): entry `i` takes a file from version `i` to `i + 1`. Run
/// with foreign keys off; each must leave `pragma_foreign_key_check` empty.
pub fn sqlite_migrations() -> &'static [&'static str] {
    migrations::MIGRATIONS
}

/// [`sqlite_migrations`] without the search index: migration 4 only adds
/// `message_bodies.search_text`, migration 5 does nothing, migration 34 only
/// adds `messages.attachment_names`. A store brought
/// up to date with these has every table and index of one brought up with
/// the real ones, without the FTS5 table, its view and its triggers (tested).
/// The import runs these on its copy, where views and triggers are off and
/// the old search index is never read.
pub fn import_sqlite_migrations() -> Vec<&'static str> {
    migrations::MIGRATIONS
        .iter()
        .enumerate()
        .map(|(i, sql)| match i + 1 {
            4 => "ALTER TABLE message_bodies ADD COLUMN search_text TEXT;",
            5 => "",
            34 => migrations::ATTACHMENT_NAMES_COLUMN,
            _ => *sql,
        })
        .collect()
}

/// PostgreSQL baseline, part one: the tables (and the `meta` rows a new
/// store starts with).
pub fn baseline_tables() -> &'static str {
    pg_schema::BASELINE_TABLES
}

/// PostgreSQL baseline, part two: indexes, the search index, the item-total
/// triggers and the list-member cascade.
pub fn baseline_indexes() -> &'static str {
    pg_schema::BASELINE_INDEXES
}

/// After the import created the baseline's tables in `tx`, before it loads
/// a row: records the baseline as version 1 and applies every later
/// PostgreSQL migration with the step the engine's own migration uses
/// (`wemailit_sql::apply_migration`). Returns the version reached.
///
/// Before the load, unlike the server's import: the old file was brought to
/// the last SQLite version on the copy, so its rows already have the shape
/// of the last PostgreSQL version (SQLite migration 23 is PostgreSQL 2,
/// 24 is 3), and they go into the tables and columns the later migrations
/// make (`image_senders`, `contact_deleted.is_list`, `contact_list_undo`).
/// That is right only while every later migration just makes tables,
/// columns and indexes, changes no row and adds no trigger, and needs
/// nothing of [`baseline_indexes`] (tested:
/// `the_later_migrations_only_make_things`).
///
/// # Errors
///
/// The version whose migration failed, and the error.
pub fn apply_later_migrations(
    tx: &Conn,
    applied_at: i64,
) -> std::result::Result<i64, (i64, wemailit_sql::Error)> {
    apply_later_migrations_of(tx, pg_schema::PG_MIGRATIONS, applied_at)
}

/// [`apply_later_migrations`] for a given list (tests: the store has no
/// later migration yet, so a made-up one shows the loop runs).
fn apply_later_migrations_of(
    tx: &Conn,
    migrations: &[&[&str]],
    applied_at: i64,
) -> std::result::Result<i64, (i64, wemailit_sql::Error)> {
    wemailit_sql::apply_after_baseline(tx, migrations, applied_at)
}

/// The SQLite migration that makes the one-open-transfer index: before it
/// runs on the old file's copy, [`OPEN_TRANSFER_DUPLICATES`] must find no
/// row (else refuse with [`open_transfer_duplicates_message`]), as the
/// engine's own migration does.
pub const ONE_OPEN_TRANSFER_VERSION: usize = super::migrations::ONE_OPEN_TRANSFER_VERSION;

/// The ids of open `calendar_transfers` rows that share their item with
/// another open row (at most 10; no parameters).
pub const OPEN_TRANSFER_DUPLICATES: &str = super::calendar_transfer::OPEN_TRANSFER_DUPLICATES;

/// The refusal for open rows `ids` that share one item: names the rows and
/// says how to settle them. Holds no value from the rows.
pub fn open_transfer_duplicates_message(ids: &[i64]) -> String {
    super::calendar_transfer::open_transfer_duplicates_message(ids)
}

/// The PostgreSQL schema version this engine makes.
///
/// # Errors
///
/// Never in practice (the count fits).
pub fn known_version() -> Result<i64> {
    pg::known_version()
}

/// Checks a mail store schema name (as the engine does) and returns the
/// transaction advisory key its migrations run under. An import holds it
/// for its whole transaction, so an engine setting the same schema up waits.
///
/// # Errors
///
/// A name the mail store refuses.
pub fn migrate_lock_key(schema: &str) -> Result<i64> {
    pg::check_schema_name(schema)?;
    Ok(pg::migrate_lock_key(schema))
}

/// Inside a transaction holding [`migrate_lock_key`]: what the engine does
/// before its migrations (creates the schema when it does not exist,
/// refuses one another role owns or that holds the server's own store,
/// creates `schema_version`). Returns the schema's version (0: not set up).
///
/// # Errors
///
/// As described, or database errors.
pub fn prepare_schema(tx: &Conn, schema: &str) -> Result<i64> {
    pg::check_schema_name(schema)?;
    pg::prepare_schema(tx, schema)
}

/// Writes the PostgreSQL search document of each message of `ids` from
/// what is stored now (subject, people, preview and cached body text), in
/// the caller's transaction: exactly what the store writes after each
/// change it indexes ([`crate::search::tsvector_text`]). A document
/// PostgreSQL refuses is replaced by the message's account lexeme alone,
/// with a warning (no values).
///
/// # Errors
///
/// Database errors.
pub fn rebuild_search(tx: &Tx<'_>, ids: &[i64]) -> Result<()> {
    sql::refresh_search(tx, ids)
}

/// `text` with every U+0000 replaced by U+FFFD (borrowed when it has none).
pub fn clean_text(text: &str) -> Cow<'_, str> {
    crate::nul_text::clean_str(text)
}

/// JSON text with U+0000 replaced, raw or as a `\u0000` escape in its
/// strings and keys (`nul_text::clean_json`: a JSON value is written again
/// only when it has such an escape; text that does not parse is kept as is).
pub fn clean_json(json: &str) -> Cow<'_, str> {
    match clean_text(json) {
        Cow::Borrowed(json) => crate::nul_text::clean_json(json),
        Cow::Owned(json) => Cow::Owned(crate::nul_text::clean_json(&json).into_owned()),
    }
}

/// A key as the PostgreSQL store keeps it in an index: at most
/// [`MAX_KEY_BYTES`], cut at a character boundary.
pub fn index_key(key: &str) -> &str {
    crate::search::cut_at(key, MAX_KEY_BYTES)
}

/// A JSON list of message ids (`In-Reply-To`, `References`) as the
/// PostgreSQL store writes it: cleaned as [`clean_json`], then, when an id
/// is longer than [`MAX_KEY_BYTES`], each id cut ([`index_key`]) and the
/// list written again as the store serialises it. Text that is not a list
/// of strings is only cleaned.
///
/// Memory stays within a small multiple of the text: the list is read twice
/// without keeping its ids (once to see whether one is too long, once to
/// write the cut list), never into a list of strings.
pub fn index_key_list(json: &str) -> Cow<'_, str> {
    let cleaned = clean_json(json);
    // No id can be longer than the whole list.
    if cleaned.len() <= MAX_KEY_BYTES {
        return cleaned;
    }
    match cut_key_list(&cleaned) {
        Some(cut) => Cow::Owned(cut),
        None => cleaned,
    }
}

/// `json` with each id cut to [`MAX_KEY_BYTES`], written as `serde_json`
/// writes a list of strings; `None` when it is not a JSON list of strings
/// or no id is too long.
fn cut_key_list(json: &str) -> Option<String> {
    use serde::de::{DeserializeSeed, Deserializer as _, SeqAccess, Visitor};
    use std::fmt;

    /// Pass 1: whether some id is too long (`Ok(true)`).
    struct Scan;
    impl<'de> Visitor<'de> for Scan {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of message ids")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
            let mut long = false;
            while let Some(len) = seq.next_element_seed(Len)? {
                long |= len > MAX_KEY_BYTES;
            }
            Ok(long)
        }
    }
    /// One id's length, without keeping it.
    struct Len;
    impl<'de> DeserializeSeed<'de> for Len {
        type Value = usize;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<usize, D::Error> {
            d.deserialize_str(self)
        }
    }
    impl Visitor<'_> for Len {
        type Value = usize;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a message id")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<usize, E> {
            Ok(v.len())
        }
    }
    /// Pass 2: the cut list, written into the string.
    struct Write<'a>(&'a mut String);
    impl<'de> Visitor<'de> for Write<'_> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of message ids")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            self.0.push('[');
            let mut first = true;
            loop {
                let mark = self.0.len();
                if !first {
                    self.0.push(',');
                }
                if seq.next_element_seed(Put(&mut *self.0))?.is_none() {
                    self.0.truncate(mark);
                    break;
                }
                first = false;
            }
            self.0.push(']');
            Ok(())
        }
    }
    /// One id, cut and written as a JSON string.
    struct Put<'a>(&'a mut String);
    impl<'de> DeserializeSeed<'de> for Put<'_> {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_str(self)
        }
    }
    impl Visitor<'_> for Put<'_> {
        type Value = ();
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a message id")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<(), E> {
            let quoted = serde_json::to_string(index_key(v)).map_err(E::custom)?;
            self.0.push_str(&quoted);
            Ok(())
        }
    }

    let mut de = serde_json::Deserializer::from_str(json);
    let long = de.deserialize_seq(Scan).ok()?;
    de.end().ok()?;
    if !long {
        return None;
    }
    let mut out = String::with_capacity(json.len());
    let mut de = serde_json::Deserializer::from_str(json);
    de.deserialize_seq(Write(&mut out)).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use wemailit_sql::rusqlite::Connection;
    use wemailit_sql::testing::TestDb;

    use super::*;

    /// The schema (kind, name, table, SQL) of `conn`, without SQLite's own
    /// rows and the search index's objects.
    fn schema(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        let mut stmt = conn
            .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .filter(
                |(_, name, table, _): &(String, String, String, Option<String>)| {
                    !name.starts_with("sqlite_")
                        && !is_sqlite_search_object(table)
                        && !is_sqlite_search_object(name)
                },
            )
            .collect()
    }

    fn run(conn: &Connection, migrations: &[&str], from: usize, to: usize) {
        conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        for sql in &migrations[from..to] {
            conn.execute_batch(sql).unwrap();
        }
    }

    /// Lists of message ids are cut exactly as the store writes them (each
    /// id cut, the list written as `serde_json` writes a list of strings),
    /// read without keeping the ids; anything else is only cleaned.
    #[test]
    fn key_lists_are_cut_as_the_store_writes_them() {
        let long = "i".repeat(3000);
        let accented = "\u{e9}".repeat(1500);
        let lists: Vec<Vec<String>> = vec![
            vec![],
            vec!["<a@x>".to_owned()],
            vec!["<b\"q\\>".to_owned(); 900],
            vec![long.clone(), "<b\"q\\\u{1}>".to_owned(), accented.clone()],
            vec![format!("{long}x"), long.clone()],
        ];
        for ids in lists {
            let json = serde_json::to_string(&ids).unwrap();
            let want = if ids.iter().any(|i| i.len() > MAX_KEY_BYTES) {
                serde_json::to_string(&ids.iter().map(|i| index_key(i)).collect::<Vec<_>>())
                    .unwrap()
            } else {
                json.clone()
            };
            assert_eq!(index_key_list(&json), want, "{} ids", ids.len());
        }
        for kept in [
            format!("[1,\"{long}\"]"),
            format!("[\"{long}\"] x"),
            format!("{{\"a\":\"{long}\"}}"),
            format!("[\"{long}\""),
        ] {
            assert_eq!(index_key_list(&kept), kept);
        }
        // Spaces and escapes in the input do not matter: the output is the
        // store's own writing.
        let spaced = format!("[ \"\\u0041{long}\" , \"b\" ]");
        assert_eq!(
            index_key_list(&spaced),
            serde_json::to_string(&[index_key(&format!("A{long}")), "b"]).unwrap()
        );
    }

    /// No migration the import runs on an old file (from 3 on: migration 2
    /// runs only on a version 1 file, which has no search index) names the
    /// search index or rewrites a table's SQL (`RENAME`, `DROP COLUMN` make
    /// SQLite parse every trigger and view again, which could reach the FTS5
    /// module): a later migration cannot add one unseen.
    #[test]
    fn the_import_migrations_never_touch_the_search_index() {
        for (i, sql) in import_sqlite_migrations().iter().enumerate().skip(2) {
            let upper = sql.to_ascii_uppercase();
            assert!(
                !sql.contains("message_search"),
                "migration {} names the search index",
                i + 1
            );
            assert!(!upper.contains("RENAME"), "migration {} renames", i + 1);
            assert!(
                !upper.contains("DROP COLUMN"),
                "migration {} drops a column",
                i + 1
            );
        }
    }

    /// The engine's PostgreSQL migrations after the baseline only make
    /// tables, columns and indexes (no row changed, no trigger, nothing
    /// dropped or renamed), so the import may run them before it loads the
    /// rows of a file already at the last SQLite version (see
    /// [`apply_later_migrations`]); and each SQLite migration from 23 on has
    /// its PostgreSQL one, in step.
    #[test]
    fn the_later_migrations_only_make_things() {
        let later = &pg_schema::PG_MIGRATIONS[1..];
        assert_ne!(later.len(), 0);
        let baseline_tables = normalized(pg_schema::BASELINE_TABLES);
        let baseline_indexes = normalized(pg_schema::BASELINE_INDEXES);
        for (i, parts) in later.iter().enumerate() {
            let version = i + 2;
            for part in *parts {
                // No function body, where any statement could hide.
                assert!(
                    !part.contains("$$"),
                    "PostgreSQL migration {version} has a body"
                );
                for statement in statements(part) {
                    let kind = statement_kind(&statement).unwrap_or_else(|| {
                        panic!("PostgreSQL migration {version}: not allowed: {statement}")
                    });
                    // What it makes is new: not in the baseline, which runs
                    // its indexes after these.
                    let name = made_name(&statement, kind);
                    if kind != Made::Column {
                        for (what, text) in
                            [("tables", &baseline_tables), ("indexes", &baseline_indexes)]
                        {
                            assert!(
                                !text.contains(&format!(" {name} ")),
                                "PostgreSQL migration {version} makes {name}, which the \
                                 baseline's {what} name"
                            );
                        }
                    }
                }
            }
        }
        // SQLite 22 is the baseline (PostgreSQL 1); each later SQLite
        // migration has a PostgreSQL one.
        assert_eq!(sqlite_migrations().len() - 22, later.len());
    }

    /// What an allowed statement of a later migration makes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Made {
        Table,
        Index,
        Column,
    }

    /// `sql` without `--` comments, every run of white space one space, in
    /// upper case, with a space at both ends.
    fn normalized(sql: &str) -> String {
        let text: String = sql
            .lines()
            .map(|l| l.split("--").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            " {} ",
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_uppercase()
                .replace(" (", " ( ")
        )
    }

    /// The statements of `sql`, [`normalized`] (none of the migrations has
    /// a `;` inside a string).
    fn statements(sql: &str) -> Vec<String> {
        sql.split(';')
            .map(normalized)
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    /// The allow-list: `CREATE TABLE name (…)` (not `AS SELECT`),
    /// `CREATE [UNIQUE] INDEX name ON …`, and `ALTER TABLE name ADD COLUMN …`
    /// with that one action (no comma outside parentheses). Anything else
    /// (a row written, a trigger, a function, a drop, a rename) is `None`.
    fn statement_kind(s: &str) -> Option<Made> {
        let words: Vec<&str> = s.split_whitespace().collect();
        match words.as_slice() {
            ["CREATE", "TABLE", _, "(", ..] if !s.contains(" SELECT ") => Some(Made::Table),
            ["CREATE", "INDEX", _, "ON", ..] | ["CREATE", "UNIQUE", "INDEX", _, "ON", ..] => {
                Some(Made::Index)
            }
            ["ALTER", "TABLE", _, "ADD", "COLUMN", ..] => {
                let mut depth = 0i32;
                for c in s.chars() {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        ',' if depth == 0 => return None,
                        _ => {}
                    }
                }
                Some(Made::Column)
            }
            _ => None,
        }
    }

    /// The name a [`statement_kind`] statement makes (the table, the index,
    /// or the table a column is added to).
    fn made_name(s: &str, kind: Made) -> String {
        let words: Vec<&str> = s.split_whitespace().collect();
        let at = match (kind, words.get(1)) {
            (Made::Index, Some(&"UNIQUE")) => 3,
            _ => 2,
        };
        words[at].to_owned()
    }

    #[test]
    fn the_allow_list_refuses_what_changes_rows() {
        for bad in [
            "INSERT INTO meta VALUES ('a', 'b')",
            "UPDATE messages SET seen = 1",
            "DELETE FROM meta",
            "CREATE TRIGGER t AFTER INSERT ON a FOR EACH ROW EXECUTE FUNCTION f()",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT 1'",
            "DROP TABLE meta",
            "ALTER TABLE a RENAME TO b",
            "ALTER TABLE a ADD COLUMN x INT, DROP COLUMN y",
            "ALTER TABLE a DROP COLUMN y",
            "CREATE TABLE a AS SELECT * FROM messages",
            "TRUNCATE meta",
        ] {
            let s = &statements(bad)[0];
            assert_eq!(statement_kind(s), None, "{bad}");
        }
        for good in [
            "CREATE TABLE a (x BIGINT, y TEXT, UNIQUE (x, y))",
            "CREATE UNIQUE INDEX a_x ON a (x)",
            "ALTER TABLE a ADD COLUMN x SMALLINT NOT NULL DEFAULT 0 CHECK (x IN (0, 1))",
        ] {
            assert!(statement_kind(&statements(good)[0]).is_some(), "{good}");
        }
    }

    /// The tables, their columns, and the named indexes of a SQLite store.
    fn lite_shape(conn: &Connection) -> BTreeSet<(String, String)> {
        let mut shape = BTreeSet::new();
        let mut s = conn
            .prepare(
                "SELECT type, name, tbl_name FROM sqlite_master \
                 WHERE type IN ('table', 'index') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
            )
            .unwrap();
        let entries: Vec<(String, String, String)> = s
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .filter(|(_, n, t): &(String, String, String)| {
                !is_sqlite_search_object(n) && !is_sqlite_search_object(t)
            })
            .collect();
        for (kind, name, _) in entries {
            if kind == "index" {
                shape.insert(("index".to_owned(), name));
                continue;
            }
            let mut c = conn
                .prepare("SELECT name FROM pragma_table_info(?1)")
                .unwrap();
            for col in c
                .query_map([name.as_str()], |r| r.get::<_, String>(0))
                .unwrap()
            {
                shape.insert((name.clone(), col.unwrap()));
            }
        }
        shape
    }

    /// The same for the PostgreSQL schema `schema`: tables with their
    /// columns, and the indexes that are not a key's or a constraint's.
    fn pg_shape(conn: &wemailit_sql::Conn, schema: &str) -> BTreeSet<(String, String)> {
        let mut shape: BTreeSet<(String, String)> = conn
            .query_map(
                "SELECT table_name::text, column_name::text FROM information_schema.columns \
                  WHERE table_schema::text = ?1",
                [schema],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
            .into_iter()
            .collect();
        let indexes: Vec<String> = conn
            .query_map(
                "SELECT i.relname::text FROM pg_index x
                   JOIN pg_class i ON i.oid = x.indexrelid
                   JOIN pg_namespace n ON n.oid = i.relnamespace
                  WHERE n.nspname::text = ?1
                    AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = x.indexrelid)",
                [schema],
                |r| r.get(0),
            )
            .unwrap();
        for name in indexes {
            shape.insert(("index".to_owned(), name));
        }
        shape
    }

    /// [`INDEXED_TEXT_COLUMNS`] is exactly the set of `Text` columns (not
    /// cut) that sit in a B-tree index of the PostgreSQL schema.
    #[test]
    fn the_indexed_text_columns_are_listed() {
        let Some(db) = TestDb::or_skip("importindexed") else {
            return;
        };
        let schema = db.schema().to_owned();
        let conn = db.connect().unwrap();
        conn.batch(baseline_tables()).unwrap();
        for part in pg_schema::PG_MIGRATIONS[1..].iter().flat_map(|m| m.iter()) {
            conn.batch(part).unwrap();
        }
        conn.batch(baseline_indexes()).unwrap();
        let indexed: BTreeSet<(String, String)> = conn
            .query_map(
                "SELECT DISTINCT t.relname::text, a.attname::text
                   FROM pg_index x
                   JOIN pg_class t ON t.oid = x.indrelid
                   JOIN pg_class i ON i.oid = x.indexrelid
                   JOIN pg_am m ON m.oid = i.relam AND m.amname = 'btree'
                   JOIN pg_namespace n ON n.oid = t.relnamespace
                   JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ANY (x.indkey)
                  WHERE n.nspname::text = ?1 AND a.atttypid = 'text'::regtype",
                [schema.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
            .into_iter()
            .collect();
        let uncut: BTreeSet<(String, String)> = indexed
            .into_iter()
            .filter(|(t, c)| {
                TABLES
                    .iter()
                    .find(|d| d.name == t)
                    .and_then(|d| d.columns.iter().find(|col| col.name == c))
                    .is_some_and(|col| matches!(col.kind, Text | Json))
            })
            .collect();
        let listed: BTreeSet<(String, String)> = INDEXED_TEXT_COLUMNS
            .iter()
            .map(|(t, c)| ((*t).to_owned(), (*c).to_owned()))
            .collect();
        assert_eq!(listed, uncut);
    }

    /// Each later step makes the same thing on both back ends: the tables,
    /// columns and named indexes SQLite migration `22 + k` adds are exactly
    /// what PostgreSQL migration `1 + k` adds (by content, not only by
    /// count).
    #[test]
    fn the_later_steps_match_by_content() {
        let Some(db) = TestDb::or_skip("importsteps") else {
            return;
        };
        let schema = db.schema().to_owned();
        let conn = db.connect().unwrap();
        conn.batch(baseline_tables()).unwrap();
        conn.batch(baseline_indexes()).unwrap();
        let lite = Connection::open_in_memory().unwrap();
        let import = import_sqlite_migrations();
        run(&lite, &import, 0, 22);
        for (k, parts) in pg_schema::PG_MIGRATIONS[1..].iter().enumerate() {
            let lite_before = lite_shape(&lite);
            run(&lite, &import, 22 + k, 23 + k);
            let lite_added: BTreeSet<_> = lite_shape(&lite)
                .difference(&lite_before)
                .cloned()
                .collect();
            let pg_before = pg_shape(&conn, &schema);
            for part in *parts {
                conn.batch(part).unwrap();
            }
            let pg_added: BTreeSet<_> = pg_shape(&conn, &schema)
                .difference(&pg_before)
                .cloned()
                .collect();
            assert_ne!(
                lite_added.len(),
                0,
                "SQLite migration {} adds nothing",
                23 + k
            );
            assert_eq!(
                lite_added,
                pg_added,
                "SQLite migration {} and PostgreSQL migration {}",
                23 + k,
                2 + k
            );
        }
    }

    /// The import's later-migration loop (the engine's own migration step,
    /// `wemailit_sql::apply_migration`): with a made-up list, the baseline
    /// is recorded as version 1 and each later migration runs and is recorded
    /// in order; a failing one names its version.
    #[test]
    fn the_later_migrations_run_after_the_baseline() {
        let Some(db) = TestDb::or_skip("importmig") else {
            return;
        };
        let conn = db.connect().unwrap();
        conn.batch(
            "CREATE TABLE schema_version (version BIGINT PRIMARY KEY, applied_at BIGINT NOT NULL);
             CREATE TABLE base (x BIGINT);",
        )
        .unwrap();
        let list: &[&[&str]] = &[
            &["CREATE TABLE base (x BIGINT)"],
            &["CREATE TABLE later (y BIGINT)"],
            &[
                "ALTER TABLE later ADD COLUMN z BIGINT",
                "INSERT INTO later (y, z) VALUES (1, 2)",
            ],
        ];
        assert_eq!(apply_later_migrations_of(&conn, list, 7).ok(), Some(3));
        let versions: Vec<(i64, i64)> = conn
            .query_map(
                "SELECT version, applied_at FROM schema_version ORDER BY version",
                (),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(versions, vec![(1, 7), (2, 7), (3, 7)]);
        let z: i64 = conn
            .query_row("SELECT z FROM later", (), |r| r.get(0))
            .unwrap();
        assert_eq!(z, 2);

        let broken: &[&[&str]] = &[&[], &["CREATE TABLE later (y BIGINT)"]];
        let other = db.another("importmig2").unwrap();
        let conn = other.connect().unwrap();
        conn.batch(
            "CREATE TABLE schema_version (version BIGINT PRIMARY KEY, applied_at BIGINT NOT NULL);
             CREATE TABLE later (y BIGINT);",
        )
        .unwrap();
        let (version, _) = apply_later_migrations_of(&conn, broken, 7).unwrap_err();
        assert_eq!(version, 2);
    }

    /// The import's migrations without the search index make the same
    /// tables, columns and indexes as the engine's, from every version.
    #[test]
    fn the_import_migrations_match_the_engines_without_search() {
        let real = sqlite_migrations();
        let import = import_sqlite_migrations();
        assert_eq!(real.len(), import.len());
        let full = Connection::open_in_memory().unwrap();
        run(&full, real, 0, real.len());
        let want = schema(&full);
        assert!(want.iter().any(|(_, n, _, _)| n == "draft_sent_copies"));
        for from in 0..=real.len() {
            let conn = Connection::open_in_memory().unwrap();
            run(&conn, real, 0, from);
            run(&conn, &import, from, import.len());
            assert_eq!(schema(&conn), want, "from version {from}");
            let columns = |c: &Connection, t: &str| -> Vec<(String, String, i64, i64)> {
                let mut s = c
                    .prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info(?1)")
                    .unwrap();
                s.query_map([t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            };
            for t in TABLES {
                assert_eq!(columns(&conn, t.name), columns(&full, t.name), "{}", t.name);
            }
        }
    }

    /// [`TABLES`] against the last SQLite schema and the PostgreSQL schema:
    /// the same tables, columns (names, kinds, order in PostgreSQL), keys,
    /// identity columns and `AUTOINCREMENT`.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn the_table_list_matches_both_schemas() {
        // SQLite: the engine's own migrations.
        let lite = Connection::open_in_memory().unwrap();
        run(&lite, sqlite_migrations(), 0, sqlite_migrations().len());
        let mut stmt = lite
            .prepare(
                "SELECT name, sql FROM sqlite_master WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
            )
            .unwrap();
        let lite_tables: BTreeMap<String, String> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .filter(|(name, _): &(String, String)| !is_sqlite_search_object(name))
            .collect();
        let described: Vec<&str> = TABLES.iter().map(|t| t.name).collect();
        let mut sorted = described.clone();
        sorted.sort_unstable();
        assert_eq!(
            lite_tables.keys().map(String::as_str).collect::<Vec<_>>(),
            sorted,
            "SQLite tables"
        );
        for t in TABLES {
            let mut s = lite
                .prepare("SELECT name, type, pk FROM pragma_table_info(?1) ORDER BY cid")
                .unwrap();
            let cols: Vec<(String, String, i64)> = s
                .query_map([t.name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let want: Vec<&Column> = t.columns.iter().filter(|c| c.kind != Rowid).collect();
            let mut got_names: Vec<&str> = cols.iter().map(|(n, _, _)| n.as_str()).collect();
            let mut want_names: Vec<&str> = want.iter().map(|c| c.name).collect();
            got_names.sort_unstable();
            want_names.sort_unstable();
            assert_eq!(got_names, want_names, "SQLite columns of {}", t.name);
            for (name, ty, _) in &cols {
                let col = want.iter().find(|c| c.name == name).unwrap();
                let expect = match col.kind {
                    Int | Flag => "INTEGER",
                    Text | Json | Key | KeyList => "TEXT",
                    Blob => "BLOB",
                    Rowid => unreachable!(),
                };
                assert_eq!(ty, expect, "SQLite type of {}.{name}", t.name);
            }
            let mut pk: Vec<(i64, &str)> = cols
                .iter()
                .filter(|(_, _, pk)| *pk > 0)
                .map(|(n, _, pk)| (*pk, n.as_str()))
                .collect();
            pk.sort_unstable();
            let pk: Vec<&str> = pk.into_iter().map(|(_, n)| n).collect();
            if t.name == "message_refs" {
                assert_eq!(pk, Vec::<&str>::new(), "SQLite primary key of message_refs");
            } else {
                assert_eq!(pk, t.key, "SQLite primary key of {}", t.name);
            }
            let sql = &lite_tables[t.name];
            assert_eq!(
                sql.contains("AUTOINCREMENT"),
                t.autoincrement,
                "AUTOINCREMENT of {}",
                t.name
            );
            // A key's column is of a kind that orders the same on both.
            for k in t.key {
                assert!(t.columns.iter().any(|c| c.name == *k), "{}.{k}", t.name);
            }
        }

        // PostgreSQL: the baseline, as the engine makes it.
        let Some(db) = TestDb::or_skip("importdesc") else {
            return;
        };
        let schema = db.schema().to_owned();
        let conn = db.connect().unwrap();
        conn.batch(baseline_tables()).unwrap();
        for part in pg_schema::PG_MIGRATIONS[1..].iter().flat_map(|m| m.iter()) {
            conn.batch(part).unwrap();
        }
        conn.batch(baseline_indexes()).unwrap();
        let pg_tables: Vec<String> = conn
            .query_map(
                "SELECT tablename::text FROM pg_tables WHERE schemaname::text = ?1 \
                 ORDER BY tablename",
                [schema.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        let mut want_pg: Vec<&str> = sorted.clone();
        want_pg.push(SEARCH_TABLE);
        want_pg.sort_unstable();
        assert_eq!(pg_tables, want_pg, "PostgreSQL tables");
        for t in TABLES {
            let cols: Vec<(String, String, String, Option<String>)> = conn
                .query_map(
                    "SELECT column_name::text, data_type::text, is_identity::text, \
                            collation_name::text \
                       FROM information_schema.columns \
                      WHERE table_schema::text = ?1 AND table_name::text = ?2 \
                      ORDER BY ordinal_position",
                    [schema.as_str(), t.name],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(
                cols.iter().map(|(n, ..)| n.as_str()).collect::<Vec<_>>(),
                t.columns.iter().map(|c| c.name).collect::<Vec<_>>(),
                "PostgreSQL columns of {}",
                t.name
            );
            for ((name, ty, identity, collation), col) in cols.iter().zip(t.columns) {
                let expect = match col.kind {
                    Int | Rowid => "bigint",
                    Flag => "smallint",
                    Text | Json | Key | KeyList => "text",
                    Blob => "bytea",
                };
                assert_eq!(ty, expect, "PostgreSQL type of {}.{name}", t.name);
                if expect == "text" {
                    assert_eq!(collation.as_deref(), Some("C"), "{}.{name}", t.name);
                }
                assert_eq!(
                    identity == "YES",
                    t.identity.contains(&name.as_str()),
                    "identity of {}.{name}",
                    t.name
                );
                if col.kind == Rowid {
                    assert_eq!(name, "seq");
                }
            }
            let pk: Vec<String> = conn
                .query_map(
                    "SELECT a.attname::text FROM pg_index i \
                       JOIN pg_attribute a ON a.attrelid = i.indrelid \
                        AND a.attnum = ANY(i.indkey) \
                      WHERE i.indrelid = (?1 || '.' || ?2)::regclass AND i.indisprimary \
                      ORDER BY array_position(i.indkey::int2[], a.attnum)",
                    [schema.as_str(), t.name],
                    |r| r.get(0),
                )
                .unwrap();
            if t.name == "message_refs" {
                assert_eq!(
                    pk,
                    Vec::<String>::new(),
                    "PostgreSQL primary key of message_refs"
                );
            } else {
                assert_eq!(pk, t.key, "PostgreSQL primary key of {}", t.name);
            }
        }
    }

    #[test]
    fn values_are_made_what_the_postgresql_store_writes() {
        assert_eq!(clean_text("a\0b"), "a\u{FFFD}b");
        assert!(matches!(clean_text("plain"), Cow::Borrowed(_)));
        let json = serde_json::to_string(&["x\0y"]).unwrap();
        assert_eq!(clean_json(&json), "[\"x\u{FFFD}y\"]");
        assert_eq!(clean_json("[\"a\0\"]"), "[\"a\u{FFFD}\"]");
        let long = "é".repeat(MAX_KEY_BYTES);
        assert_eq!(index_key(&long).len(), MAX_KEY_BYTES);
        assert_eq!(index_key("short"), "short");
        let list = serde_json::to_string(&[long.as_str(), "<b@x>"]).unwrap();
        let cut: Vec<String> = serde_json::from_str(&index_key_list(&list)).unwrap();
        assert_eq!(cut[0].len(), MAX_KEY_BYTES);
        assert_eq!(cut[1], "<b@x>");
        assert!(matches!(index_key_list("[\"<a@x>\"]"), Cow::Borrowed(_)));
        assert_eq!(index_key_list("not json"), "not json");
    }
}
