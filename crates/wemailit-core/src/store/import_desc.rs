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
//! - [`baseline_tables`], [`baseline_indexes`], [`later_migrations`],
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
];

/// PostgreSQL's search table: not in [`TABLES`], its rows are written by
/// [`rebuild_search`], one per message.
pub const SEARCH_TABLE: &str = "message_search";

/// The names of the SQLite search index's objects (migrations 4 and 5): the
/// FTS5 table and its source view. An old file holds them exactly as the
/// engine made them, plus the FTS5 table's own tables
/// (`message_search_data`, `_idx`, `_config`, `_docsize`, `_content`) and the
/// six `message_search_*` triggers. The import never reads any of them.
pub const SQLITE_SEARCH_OBJECTS: &[&str] = &["message_search", "message_search_source"];

/// Whether `name` belongs to SQLite's search index (the FTS5 table, its own
/// tables, its view or its triggers).
pub fn is_sqlite_search_object(name: &str) -> bool {
    name == "message_search" || name.starts_with("message_search_")
}

/// The most bytes PostgreSQL's store keeps of a text in a B-tree index
/// ([`Kind::Key`]).
pub const MAX_KEY_BYTES: usize = sql::PG_MAX_KEY_BYTES;

/// The largest value the engine stores: a cached message body is at most
/// `limits.max_body_size`, which may be set up to the IMAP client's
/// response limit (256 MiB).
pub const MAX_VALUE_BYTES: usize = crate::imap::conn::MAX_RESPONSE;

/// The engine's SQLite migrations, as it ran them (`PRAGMA user_version` is
/// their count): entry `i` takes a file from version `i` to `i + 1`. Run
/// with foreign keys off; each must leave `pragma_foreign_key_check` empty.
pub fn sqlite_migrations() -> &'static [&'static str] {
    migrations::MIGRATIONS
}

/// [`sqlite_migrations`] without the search index: migration 4 only adds
/// `message_bodies.search_text`, migration 5 does nothing. A store brought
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

/// The PostgreSQL migrations after the baseline (entry `i` takes the schema
/// from version `i + 1` to `i + 2`), each run as one batch per part.
pub fn later_migrations() -> &'static [&'static [&'static str]] {
    pg_schema::PG_MIGRATIONS.get(1..).unwrap_or(&[])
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
pub fn index_key_list(json: &str) -> Cow<'_, str> {
    let cleaned = clean_json(json);
    let Ok(ids) = serde_json::from_str::<Vec<String>>(&cleaned) else {
        return cleaned;
    };
    if ids.iter().all(|id| id.len() <= MAX_KEY_BYTES) {
        return cleaned;
    }
    let cut: Vec<&str> = ids.iter().map(|id| index_key(id)).collect();
    match serde_json::to_string(&cut) {
        Ok(json) => Cow::Owned(json),
        Err(_) => cleaned,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
