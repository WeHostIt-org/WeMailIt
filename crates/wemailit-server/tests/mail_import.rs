//! The import of an old SQLite mail store (`mail.db`) into the mail store's
//! PostgreSQL schema (`wemailit_server::import::mail`): every row of every
//! table arrives as the PostgreSQL store would have written it (U+0000
//! replaced, also as `\u0000` in JSON, keys cut to what an index takes, the
//! calendars' and address books' totals counted again), ids and sequences
//! carry over, the search documents are written anew; every old schema
//! version, a write-ahead log and a hot journal; a failure or crash at every
//! point leaves either an empty schema and the untouched file or a finished
//! import the next start completes; a different file later stops the start
//! and names both ways out; two servers at once import once; both old files
//! import in one start, and a failed mail import keeps the server's; hostile
//! files are refused in bounded time; an engine-made store reads the same
//! through the API after the trip through `mail.db`. Every log line of the
//! test binary is captured and checked for the fixtures' values.

#![allow(clippy::too_many_lines)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::{Client, TempDir, TestServer};
use serde_json::{json, Value as Json};
use wemailit_core::mail_import::{self, Kind, Table};
use wemailit_core::testing::FakeContacts;
use wemailit_core::TestHooks;
use wemailit_server::crypto::Keyring;
use wemailit_server::import::mail::{
    import_at_start, remind, Fault, ImportOptions, Outcome, REMINDER_DAYS, SCRATCH_DIR,
};
use wemailit_server::import::{imported_name, Limits, OldFile, RenameOutcome};
use wemailit_server::mail::{MailOptions, MAIL_DB_FILE_NAME};
use wemailit_server::AppState;
use wemailit_sql::rusqlite::{self, Connection};
use wemailit_sql::ValueRef;

/// The tests' clock (as `common::Builder`'s).
const NOW: i64 = 1_800_000_000;

/// Every distinctive text value of the fixtures contains this; no log line
/// and no error may.
const MARK: &str = "Mail-Fixture-Marker";

/// The time budget the hostile-file tests give SQLite.
const BUDGET: Duration = Duration::from_secs(3);

/// The SQL of a statement that never ends.
const ENDLESS: &str =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

// ---------------------------------------------------------------------------
// Log capture (one subscriber for the whole binary)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn logs() -> &'static Capture {
    static LOGS: OnceLock<Capture> = OnceLock::new();
    LOGS.get_or_init(|| {
        let capture = Capture::default();
        let writer = capture.clone();
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .try_init();
        capture
    })
}

fn log_text() -> String {
    String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned()
}

/// No fixture value in the logs so far, nor in `error`.
fn assert_no_values(error: Option<&str>) {
    let text = log_text();
    assert!(!text.contains(MARK), "a fixture value was logged");
    assert!(!text.contains("Zo\u{eb}"), "a fixture value was logged");
    if let Some(e) = error {
        assert!(!e.contains(MARK), "an error shows a value: {e}");
        assert!(!e.contains("Zo\u{eb}"), "an error shows a value: {e}");
    }
}

/// Log lines that contain both `needle` and `text`.
fn log_lines_with(needle: &str, text: &str) -> usize {
    log_text()
        .lines()
        .filter(|l| l.contains(needle) && l.contains(text))
        .count()
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn latest() -> usize {
    mail_import::sqlite_migrations().len()
}

/// A new old-style mail store at `path` with the first `version` of the
/// engine's own migrations (search index included), as the engine ran them.
fn legacy_at(path: &Path, version: usize) -> Connection {
    let mut conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
    for (i, sql) in mail_import::sqlite_migrations()
        .iter()
        .take(version)
        .enumerate()
    {
        let tx = conn.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
            .unwrap();
        tx.commit().unwrap();
    }
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    conn
}

fn every_byte() -> Vec<u8> {
    (0..=255u8).collect()
}

fn marked(s: &str) -> String {
    format!("{MARK} {s}")
}

/// A `Message-ID` longer than an index key.
fn long_id() -> String {
    format!("<{}@example.org>", "i".repeat(3000))
}

/// Rows for every table at the last SQLite schema, with edge values: largest
/// and smallest integers, NULLs, empty strings and blobs, blobs with every
/// byte value, U+0000 in text and in JSON (raw and as `\u0000`), keys longer
/// than an index takes (two references that become one after the cut),
/// non-ASCII text, `rowid`s out of order, ids of deleted rows above the
/// highest kept one, and wrong item totals.
fn fill_latest(conn: &Connection) {
    use rusqlite::params;
    let long = long_id();
    let long_subject_key = "s\u{e9}".repeat(1500);
    let refs = serde_json::to_string(&[long.as_str(), "<short@example.org>"]).unwrap();
    let from = json!([{ "name": marked("Zo\u{eb} Ad\u{e9}le"), "address": "zoe@example.org" }])
        .to_string();
    let host = "mail.example.org";

    conn.execute(
        "INSERT INTO accounts (id, config_json, created_at, owner, sync_outcome, sync_outcome_at)
         VALUES (7, ?1, 0, 'user:1', NULL, NULL), (9, '{}', ?2, ?3, 'connected', ?4)",
        params![
            json!({ "name": marked("Ada") }).to_string(),
            i64::MAX,
            "user:\0two",
            i64::MIN
        ],
    )
    .unwrap();
    // An account made and deleted: its id stays used (AUTOINCREMENT).
    conn.execute(
        "INSERT INTO accounts (id, config_json, created_at) VALUES (50, '{}', 1)",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM accounts WHERE id = 50", [])
        .unwrap();

    conn.execute(
        "INSERT INTO folders (id, account_id, path, name, delimiter, role, selectable,
                              uidvalidity, uidnext, highestmodseq, last_synced_at)
         VALUES (3, 7, 'INBOX', 'Inbox', '/', 'inbox', 1, ?1, 0, NULL, NULL),
                (4, 7, ?2, ?3, NULL, NULL, 0, NULL, NULL, ?4, ?5)",
        params![
            i64::MAX,
            marked("Archiv/Z\u{fc}rich"),
            marked("Z\u{fc}rich\0"),
            i64::MIN,
            i64::MAX
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversations (id, account_id, subject_key) VALUES (11, 7, ?1), (12, 7, '')",
        params![long_subject_key],
    )
    .unwrap();

    let insert_message = "INSERT INTO messages (id, account_id, folder_id, conversation_id, uid,
            modseq, seen, answered, flagged, deleted, draft, keywords_json, date, internal_date,
            subject, from_json, to_json, cc_json, message_id_header, in_reply_to_json,
            references_json, size, has_attachments, snippet, has_invitation)
         VALUES (?1, 7, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22, ?23, ?24)";
    conn.execute(
        insert_message,
        params![
            21,
            3,
            11,
            1,
            None::<i64>,
            1,
            0,
            1,
            0,
            0,
            "[\"$label\\u0000x\"]",
            i64::MIN,
            i64::MAX,
            marked("Caf\u{e9} cr\u{e8}me\0end"),
            from,
            "[{\"name\":\"B\\u0000\",\"address\":\"b@example.org\"}]",
            "[]",
            long,
            "[\"<short@example.org>\"]",
            refs,
            0,
            1,
            marked("snippet"),
            None::<i64>
        ],
    )
    .unwrap();
    conn.execute(
        insert_message,
        params![
            22,
            4,
            12,
            i64::MAX,
            5,
            0,
            0,
            0,
            0,
            1,
            "[\"a\0b\"]",
            None::<i64>,
            None::<i64>,
            None::<String>,
            "[]",
            "[]",
            "[]",
            None::<String>,
            "[]",
            "[]",
            1,
            0,
            None::<String>,
            1
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message_refs (message_id, account_id, ref)
         VALUES (21, 7, ?1), (21, 7, ?2), (22, 7, '<short@example.org>')",
        params![long, format!("{long}x")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message_bodies (message_id, account_id, raw, size, fetched_at, used_at,
                                     search_text)
         VALUES (21, 7, ?1, 256, 1, 2, ?2), (22, 7, x'', 0, 0, 0, NULL)",
        params![every_byte(), marked("body text with Zo\u{eb}")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO send_keys (rowid, account_id, key, state, report_json, sent_copy_json,
                                created_at)
         VALUES (900, 7, 'k-b', 'pending', NULL, NULL, 1),
                (5, 7, 'k-a', 'sent', '{\"x\":1}', '{\"y\":\"\\u0000\"}', ?1)",
        params![i64::MAX],
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value)
         VALUES ('store_id', '0123456789abcdef0123456789abcdef'), ('note', ?1)",
        params![marked("x\0y")],
    )
    .unwrap();

    // Totals that do not match the items (the triggers add to them).
    conn.execute(
        "INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home,
                                      display_name, color, ctag, sync_token, components,
                                      read_only, shown, sync_supported, discovered_at,
                                      last_synced_at, item_count, item_bytes, sync_gen,
                                      full_pending, shared)
         VALUES (31, 7, 'contacts', ?1, '/dav/ada/personal/', '/dav/ada/personal/', '/dav/ada/',
                 ?2, NULL, 'c1', NULL, '', 0, 1, 1, 1, NULL, 999, 999, 2, 0, 0),
                (32, 7, 'calendar', ?1, '/dav/ada/work/', '/dav/ada/work/', '/dav/ada/',
                 'Work', '#3366CC', NULL, 'tok', 'VEVENT', 1, 0, 0, 2, ?3, 0, 0, 0, 1, 1)",
        params![host, marked("Pers\u{f6}nlich"), i64::MAX],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO dav_items (id, collection_id, account_id, href, href_key, etag, size,
                                last_seen, seen_gen, raw)
         VALUES (41, 31, 7, '/dav/ada/personal/a.vcf', '/dav/ada/personal/a.vcf', '\"e1\"', 10,
                 1, 2, ?1),
                (42, 31, 7, '/dav/ada/personal/b.vcf', '/dav/ada/personal/b.vcf', NULL, 0, 1, 2,
                 x''),
                (43, 32, 7, '/dav/ada/work/ev.ics', '/dav/ada/work/ev.ics', 'e3', 5, 3, 0, ?2)",
        params![marked("BEGIN:VCARD").into_bytes(), every_byte()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO contact_index (item_id, collection_id, account_id, is_group, name,
                                    name_last_first, first_email, company, sort_first,
                                    sort_last, letter_first, letter_last, name_key, name_text,
                                    search_text, email_count, uid_key, member_count, file_key,
                                    readable)
         VALUES (41, 31, 7, 0, ?1, ?1, 'zoe@example.org', '', 'zoe', 'zoe', 'Z', 'Z', 'zoe',
                 'zoe', 'zoe example', 1, 'uid-1', 0, 'a.vcf', 1),
                (42, 31, 7, 1, 'Team', 'Team', NULL, ?2, 'team', 'team', 'T', 'T', 'team',
                 'team', 'team', 0, NULL, 2, NULL, 0)",
        params![marked("Zo\u{eb}"), "Firma\0GmbH"],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO contact_emails (item_id, account_id, address_key, address, position,
                                     label_kind, label_custom, search)
         VALUES (41, 7, 'zoe@example.org', 'Zoe@Example.org', 0, 'work', NULL, 'zoe example'),
                (41, 7, 'z2@example.org', 'z2@example.org', 1, 'custom', ?1, 'z2')",
        params![marked("label")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO contact_members (item_id, position, uid_key, address, file_key, name)
         VALUES (42, 0, 'uid-1', NULL, NULL, NULL),
                (42, 1, NULL, 'x@example.org', 'b.vcf', ?1)",
        params![marked("member")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO recent_recipients (rowid, account_id, host, address_key, address, name,
                                        last_sent_at)
         VALUES (70, 7, ?1, 'r@example.org', 'R@example.org', NULL, 5),
                (3, 7, ?1, 'q@example.org', 'q@example.org', ?2, ?3)",
        params![host, marked("Q"), i64::MAX],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO calendar_events (id, item_id, collection_id, account_id, span_start,
                                      span_end, data, details, event_key)
         VALUES (51, 43, 32, 7, ?1, ?2, ?3, '{\"d\":\"\\u0000\"}', 'k1'),
                (60, 43, 32, 7, 0, 0, '{}', '{}', 'gone')",
        params![i64::MIN, i64::MAX, format!("{{\"s\":\"{MARK}\0\"}}")],
    )
    .unwrap();
    conn.execute("DELETE FROM calendar_events WHERE id = 60", [])
        .unwrap();
    conn.execute(
        "INSERT INTO dav_consent (owner, kind, at) VALUES ('user:1', 'calendar', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO contact_deleted (id, account_id, host, collection_id, book_name, href,
                                      name, email, raw, size, deleted_at, is_list)
         VALUES (61, 7, ?1, 31, 'Personal', '/dav/ada/personal/c.vcf', ?2, NULL, x'00ff', 2, 3,
                 1)",
        params![host, marked("Old")],
    )
    .unwrap();
    // SQLite migrations 23 and 24: senders whose pictures load, and a list's
    // card kept for Undo (its AUTOINCREMENT mark past its row).
    conn.execute(
        "INSERT INTO image_senders (id, account_id, host, address_key, address, added_at)
         VALUES (71, 7, ?1, 'zoe@example.org', ?2, 5)",
        params![host, marked("Zo\u{eb}@Example.org")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO contact_list_undo (id, account_id, host, collection_id, href, raw, etag,
                                        made_at)
         VALUES (81, 7, ?1, 31, '/dav/ada/personal/list.vcf', ?2, '\"e1\"', 6)",
        params![host, marked("BEGIN:VCARD").into_bytes()],
    )
    .unwrap();
    conn.execute(
        "UPDATE sqlite_sequence SET seq = 90 WHERE name = 'contact_list_undo'",
        [],
    )
    .unwrap();
    // SQLite migration 25: a move the old server was making when it stopped
    // ('running' under its own boot), shown as Half Done after the upgrade.
    conn.execute(
        "INSERT INTO calendar_transfers (id, account_id, host, from_calendar, from_href,
                                         from_etag, event_key, summary, to_account_id, to_host,
                                         to_calendar, to_href, sent, way, state, reason,
                                         deleted_copy, boot, started_at)
         VALUES (91, 7, ?1, 31, '/dav/ada/cal/a.ics', '\"e2\"', 'uid-1', ?2, 7, ?1, 31,
                 '/dav/ada/other/a.ics', ?3, 'move', 'running', '', NULL, 'old-boot', 8)",
        params![
            host,
            marked("Dentist"),
            marked("BEGIN:VCALENDAR").into_bytes()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO calendar_deleted (id, account_id, host, collection_id, calendar_name, href,
                                       summary, start, all_day, start_date, raw, size,
                                       deleted_at, origin_href, origin_key)
         VALUES (71, 7, ?1, 32, 'Work', '/dav/ada/work/d.ics', ?2, 0, 1, '2025-01-07', x'', 0,
                 4, NULL, NULL)",
        params![host, marked("Gone")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO calendar_settings (owner, settings, updated_at)
         VALUES ('user:1', '{\"weekStart\":1}', 5)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO calendar_reminders (rowid, owner, event_id, occurrence, starts_at,
                                         dismissed, snoozed_until)
         VALUES (9, 'user:1', 51, 0, 10, 1, NULL), (2, 'user:1', 51, 1, 11, 0, 12)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO draft_folders (account_id, folder_path) VALUES (7, 'Drafts')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO draft_copies (id, account_id, draft_id, message_id, folder_path,
                                   uidvalidity, uid, revision, remove, created_at, state,
                                   size, sent, alone)
         VALUES (81, 7, 'd1', '<d1@x>', 'Drafts', 5, 6, 1, 0, 1, 0, 100, NULL, 0),
                (83, 7, 'd2', '<d2@x>', 'Drafts', NULL, NULL, 2, 1, 2, 2, NULL, 'kept_here', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO draft_sent_copies (rowid, account_id, draft_message_id, sent_message_id,
                                        raw, created_at)
         VALUES (4, 7, '<d1@x>', '<s1@x>', ?1, 9)",
        params![every_byte()],
    )
    .unwrap();
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join(MAIL_DB_FILE_NAME)
}

/// `mail.db` in `dir` at the last schema, filled with [`fill_latest`].
fn latest_fixture(dir: &Path) {
    let conn = legacy_at(&db_path(dir), latest());
    fill_latest(&conn);
}

/// `mail.db` in `dir` at the last schema with one account, folder and
/// message (and a cached body), as a small real store would hold.
fn small_fixture(dir: &Path) {
    let conn = legacy_at(&db_path(dir), latest());
    conn.execute_batch(&format!(
        "INSERT INTO accounts (id, config_json, created_at, owner) VALUES (1, '{{}}', 1, 'user:1');
         INSERT INTO folders (id, account_id, path, name, selectable) VALUES (1, 1, 'INBOX', 'INBOX', 1);
         INSERT INTO conversations (id, account_id, subject_key) VALUES (1, 1, 'k');
         INSERT INTO messages (id, account_id, folder_id, conversation_id, uid, seen, answered,
                               flagged, deleted, draft, keywords_json, subject, from_json, to_json,
                               cc_json, in_reply_to_json, references_json, size, has_attachments)
         VALUES (1, 1, 1, 1, 1, 0, 0, 0, 0, 0, '[]', '{MARK} hello', '[]', '[]', '[]', '[]', '[]',
                 3, 0);
         INSERT INTO message_bodies (message_id, account_id, raw, size, fetched_at, used_at)
         VALUES (1, 1, x'414243', 3, 1, 1);"
    ))
    .unwrap();
}

fn file_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn renamed_path(dir: &Path) -> PathBuf {
    dir.join(imported_name(MAIL_DB_FILE_NAME, NOW))
}

// ---------------------------------------------------------------------------
// Rows of both stores
// ---------------------------------------------------------------------------

/// One value, comparable and sortable (the tests compare tables as sets of
/// rows: the import reads them in no particular order).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
    Null,
    Int(i64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    fn into_sqlite(self) -> rusqlite::types::Value {
        match self {
            Self::Null => rusqlite::types::Value::Null,
            Self::Int(i) => rusqlite::types::Value::Integer(i),
            Self::Text(s) => rusqlite::types::Value::Text(s),
            Self::Blob(b) => rusqlite::types::Value::Blob(b),
        }
    }
}

type Rows = Vec<Vec<Cell>>;

/// The SQLite columns of `table` (`rowid` for PostgreSQL's `seq`).
fn sqlite_columns(table: &Table) -> Vec<String> {
    table
        .columns
        .iter()
        .map(|c| {
            if c.kind == Kind::Rowid {
                "rowid".to_owned()
            } else {
                format!("\"{}\"", c.name)
            }
        })
        .collect()
}

/// Every row of `table` in the SQLite file, sorted.
fn sqlite_rows(conn: &Connection, table: &Table) -> Rows {
    let cols = sqlite_columns(table);
    let sql = format!("SELECT {} FROM \"{}\"", cols.join(", "), table.name);
    let mut stmt = conn.prepare(&sql).unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        out.push(
            (0..cols.len())
                .map(|i| match row.get_ref(i).unwrap() {
                    rusqlite::types::ValueRef::Null => Cell::Null,
                    rusqlite::types::ValueRef::Integer(n) => Cell::Int(n),
                    rusqlite::types::ValueRef::Text(t) => {
                        Cell::Text(String::from_utf8(t.to_vec()).unwrap())
                    }
                    rusqlite::types::ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
                    rusqlite::types::ValueRef::Real(_) => panic!("no reals in the fixtures"),
                })
                .collect(),
        );
    }
    out.sort();
    out
}

/// Every row of `table` in PostgreSQL, sorted.
fn pg_rows(conn: &wemailit_sql::Conn, table: &Table) -> Rows {
    let cols: Vec<String> = table
        .columns
        .iter()
        .map(|c| format!("\"{}\"", c.name))
        .collect();
    let sql = format!("SELECT {} FROM \"{}\"", cols.join(", "), table.name);
    let mut rows: Rows = conn
        .query_map(&sql, (), |r| {
            (0..cols.len())
                .map(|i| {
                    Ok(match r.get_ref(i)? {
                        ValueRef::Null => Cell::Null,
                        ValueRef::Integer(n) => Cell::Int(n),
                        ValueRef::Bool(b) => Cell::Int(i64::from(b)),
                        ValueRef::Text(s) => Cell::Text(s.to_owned()),
                        ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
                        other => panic!("unexpected {} value", other.kind()),
                    })
                })
                .collect()
        })
        .unwrap();
    rows.sort();
    rows
}

/// A value of a column of `kind` as the PostgreSQL store writes it.
fn as_stored(kind: Kind, cell: Cell) -> Cell {
    match (kind, cell) {
        (Kind::Text, Cell::Text(s)) => Cell::Text(mail_import::clean_text(&s).into_owned()),
        (Kind::Json, Cell::Text(s)) => Cell::Text(mail_import::clean_json(&s).into_owned()),
        (Kind::Key, Cell::Text(s)) => {
            Cell::Text(mail_import::index_key(&mail_import::clean_text(&s)).to_owned())
        }
        (Kind::KeyList, Cell::Text(s)) => Cell::Text(mail_import::index_key_list(&s).into_owned()),
        (_, cell) => cell,
    }
}

/// The rows the PostgreSQL store should hold after importing the file in
/// `fixture_dir` (at the last schema): its rows, the totals counted again,
/// each value as the store writes it.
fn expected_rows(fixture_dir: &Path) -> Vec<Rows> {
    let scratch = fixture_dir.join("expected.db");
    std::fs::copy(db_path(fixture_dir), &scratch).unwrap();
    let conn = Connection::open(&scratch).unwrap();
    conn.execute_batch(
        "UPDATE dav_collections
            SET item_count = (SELECT count(*) FROM dav_items i
                               WHERE i.collection_id = dav_collections.id),
                item_bytes = (SELECT COALESCE(sum(i.size), 0) FROM dav_items i
                               WHERE i.collection_id = dav_collections.id);",
    )
    .unwrap();
    let rows = mail_import::TABLES
        .iter()
        .map(|t| {
            let mut rows: Rows = sqlite_rows(&conn, t)
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .zip(t.columns)
                        .map(|(cell, c)| as_stored(c.kind, cell))
                        .collect()
                })
                .collect();
            rows.sort();
            rows
        })
        .collect();
    drop(conn);
    std::fs::remove_file(&scratch).unwrap();
    rows
}

/// Every table of the mail schema holds exactly `expected`.
fn assert_tables(expected: &[Rows], dir: &TempDir) {
    let actual: Vec<Rows> =
        dir.mail_sql(|c| mail_import::TABLES.iter().map(|t| pg_rows(c, t)).collect());
    for ((table, want), got) in mail_import::TABLES.iter().zip(expected).zip(&actual) {
        assert_eq!(want.len(), got.len(), "row count of {}", table.name);
        // The rows hold the fixture's values: name the table only.
        assert!(want == got, "rows of {} differ", table.name);
    }
}

/// One number from the mail schema.
fn mail_number(dir: &TempDir, sql: &'static str) -> i64 {
    dir.mail_sql(move |c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

/// One text from the mail schema.
fn mail_text(dir: &TempDir, sql: &'static str) -> String {
    dir.mail_sql(move |c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

/// Relations in the mail schema (0: nothing was created).
fn relations(dir: &TempDir) -> i64 {
    let schema = dir.mail_schema().to_owned();
    dir.sql(move |c| {
        c.query_row(
            "SELECT count(*) FROM pg_class
              WHERE relnamespace = (SELECT oid FROM pg_namespace WHERE nspname::text = ?1)",
            [schema.as_str()],
            |r| r.get(0),
        )
        .unwrap()
    })
}

// ---------------------------------------------------------------------------
// Running the import
// ---------------------------------------------------------------------------

fn mail_config(dir: &TempDir) -> wemailit_sql::PgConfig {
    dir.options().mail_database()
}

/// The mail store's settings with an address where nothing listens: a test
/// that passes with it never connected.
fn unreachable(dir: &TempDir) -> wemailit_sql::PgConfig {
    wemailit_sql::PgConfig::new("127.0.0.1", 1, "wemailit", "wemailit")
        .with_schema(dir.mail_schema())
        .with_connect_timeout(Duration::from_secs(5))
}

fn run(dir: &TempDir, fault: Option<Fault>) -> anyhow::Result<Outcome> {
    run_with(
        dir,
        &ImportOptions {
            fault,
            ..ImportOptions::default()
        },
    )
}

fn run_with(dir: &TempDir, options: &ImportOptions) -> anyhow::Result<Outcome> {
    logs();
    import_at_start(dir.path(), &mail_config(dir), NOW, options)
}

fn keys(dir: &TempDir) -> Keyring {
    Keyring::load(&|_| None, dir.path()).unwrap()
}

/// The import lock of this test's mail schema.
fn import_lock(dir: &TempDir) -> i64 {
    wemailit_sql::lock_key(&format!("wemailit.mail.import/{}", dir.mail_schema()))
}

/// Holds the import lock of `dir`'s mail schema on a connection of its own.
fn hold_import_lock(dir: &TempDir) -> wemailit_sql::Conn {
    let conn = wemailit_sql::Conn::connect(&mail_config(dir)).unwrap();
    let got: bool = conn
        .query_row(
            "SELECT pg_try_advisory_lock(?1)",
            wemailit_sql::params![import_lock(dir)],
            |r| r.get(0),
        )
        .unwrap();
    assert!(got);
    conn
}

fn unlock(conn: &wemailit_sql::Conn, dir: &TempDir) {
    let released: bool = conn
        .query_row(
            "SELECT pg_advisory_unlock(?1)",
            wemailit_sql::params![import_lock(dir)],
            |r| r.get(0),
        )
        .unwrap();
    assert!(released);
}

/// Nobody holds the import lock (a refused import released it).
fn assert_lock_free(dir: &TempDir) {
    let conn = hold_import_lock(dir);
    unlock(&conn, dir);
}

/// Nothing changed: the mail schema empty, the file as it was, no new name,
/// no scratch copy.
fn assert_untouched(dir: &TempDir, original: &[u8]) {
    assert_eq!(relations(dir), 0, "nothing is left in PostgreSQL");
    assert_eq!(file_bytes(&db_path(dir.path())), original);
    assert!(!renamed_path(dir.path()).exists());
    assert_eq!(
        names_starting(dir.path(), SCRATCH_DIR),
        0,
        "no scratch copy"
    );
}

// ---------------------------------------------------------------------------
// Every row
// ---------------------------------------------------------------------------

/// Every row of every table arrives as the PostgreSQL store writes it; the
/// file is renamed, never changed; sequences, search documents, schema
/// version and the import record are there; the reminder names the renamed
/// file later.
#[test]
fn every_row_arrives_as_the_postgresql_store_writes_it() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let expected = expected_rows(dir.path());

    let Outcome::Imported { record, renamed } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert!(renamed);
    assert_eq!(record.renamed_to, imported_name(MAIL_DB_FILE_NAME, NOW));
    assert_eq!(record.legacy_version, i64::try_from(latest()).unwrap());
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    assert!(!db_path(dir.path()).exists());
    assert_eq!(names_starting(dir.path(), SCRATCH_DIR), 0);
    assert_tables(&expected, &dir);

    // What the store's own rules made of the edge values, written out by
    // hand (not with the import's own cleaning functions): U+0000 becomes
    // U+FFFD in text and in JSON columns (raw or as an escape), and a key is cut at
    // a character boundary to at most 2,000 bytes.
    for (sql, want) in [
        (
            "SELECT subject FROM messages WHERE id = 21",
            format!("{MARK} Caf\u{e9} cr\u{e8}me\u{fffd}end"),
        ),
        (
            "SELECT owner FROM accounts WHERE id = 9",
            "user:\u{fffd}two".to_owned(),
        ),
        (
            "SELECT value FROM meta WHERE key = 'note'",
            format!("{MARK} x\u{fffd}y"),
        ),
        (
            "SELECT keywords_json FROM messages WHERE id = 22",
            "[\"a\u{fffd}b\"]".to_owned(),
        ),
        (
            "SELECT keywords_json FROM messages WHERE id = 21",
            "[\"$label\u{fffd}x\"]".to_owned(),
        ),
        (
            // A plain text column (not JSON to the store): the six
            // characters of the escape are text PostgreSQL keeps as they are.
            "SELECT sent_copy_json FROM send_keys WHERE key = 'k-a'",
            "{\"y\":\"\\u0000\"}".to_owned(),
        ),
        (
            "SELECT company FROM contact_index WHERE item_id = 42",
            "Firma\u{fffd}GmbH".to_owned(),
        ),
        (
            // "sé" is 3 bytes: 666 of them and one more "s" are 1,999
            // bytes; the next "é" would pass 2,000.
            "SELECT subject_key FROM conversations WHERE id = 11",
            format!("{}s", "s\u{e9}".repeat(666)),
        ),
        (
            // ASCII: exactly the first 2,000 bytes.
            "SELECT message_id_header FROM messages WHERE id = 21",
            long_id()[..2000].to_owned(),
        ),
    ] {
        let got = dir.mail_sql(move |c| c.query_row(sql, [], |r| r.get::<String>(0)).unwrap());
        assert_eq!(got, want, "{sql}");
    }
    assert_eq!(
        mail_number(
            &dir,
            "SELECT octet_length(message_id_header)::bigint FROM messages WHERE id = 21"
        ),
        i64::try_from(mail_import::MAX_KEY_BYTES).unwrap()
    );
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(*) FROM message_refs WHERE octet_length(ref) > 2000"
        ),
        0
    );
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(DISTINCT ref) FROM message_refs WHERE message_id = 21"
        ),
        1,
        "two references that differ only after the cut are one key now"
    );
    for sql in [
        "SELECT count(*) FROM messages WHERE keywords_json::jsonb IS NOT NULL",
        "SELECT count(*) FROM messages WHERE strpos(keywords_json || to_json, '\\u0000') = 0",
    ] {
        assert_eq!(mail_number(&dir, sql), 2, "{sql}");
    }
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(*) FROM calendar_events WHERE data::jsonb IS NOT NULL
                AND strpos(details, '\\u0000') = 0"
        ),
        1
    );
    assert_eq!(
        mail_text(
            &dir,
            "SELECT item_count || '/' || item_bytes FROM dav_collections WHERE id = 31"
        ),
        "2/10",
        "the totals are counted from the items"
    );
    assert_eq!(
        mail_text(&dir, "SELECT value FROM meta WHERE key = 'store_id'"),
        "0123456789abcdef0123456789abcdef"
    );
    // Sequences past the loaded ids and SQLite's high-water marks.
    for (sql, at_least) in [
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('accounts', 'id')::regclass)",
            50,
        ),
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('calendar_events', 'id')::regclass)",
            60,
        ),
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('send_keys', 'seq')::regclass)",
            900,
        ),
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('draft_copies', 'id')::regclass)",
            83,
        ),
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('image_senders', 'id')::regclass)",
            71,
        ),
        (
            "SELECT pg_sequence_last_value(pg_get_serial_sequence('contact_list_undo', 'id')::regclass)",
            90,
        ),
        ("SELECT count(*) FROM contact_deleted WHERE is_list = 1", 1),
        (
            "SELECT count(*) FROM calendar_transfers WHERE state = 'running' AND boot = 'old-boot'",
            1,
        ),
    ] {
        assert!(mail_number(&dir, sql) >= at_least, "{sql}");
    }
    // A new row gets a new id (the trigger keeps the totals from now on).
    dir.mail_sql(|c| {
        c.execute(
            "INSERT INTO dav_items (collection_id, account_id, href, href_key, size, last_seen,
                                    raw)
             VALUES (31, 7, 'n', 'n', 4, 1, '\\x00'::bytea)",
            [],
        )
        .unwrap();
    });
    assert_eq!(
        mail_text(
            &dir,
            "SELECT item_count || '/' || item_bytes FROM dav_collections WHERE id = 31"
        ),
        "3/14"
    );
    assert!(mail_number(&dir, "SELECT max(id) FROM dav_items") > 43);
    // The search documents, one per message; the schema at this version;
    // the record of the import in the mail schema.
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM message_search"), 2);
    assert_eq!(
        mail_number(&dir, "SELECT max(version) FROM schema_version"),
        mail_import::known_version().unwrap()
    );
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(*) FROM import_log WHERE source = 'mail.db'"
        ),
        1
    );

    // Started again: nothing happens (the file has its new name; with no
    // old file the import does not even connect: an address where nothing
    // listens is never tried).
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert_eq!(
        import_at_start(
            dir.path(),
            &unreachable(&dir),
            NOW,
            &ImportOptions::default()
        )
        .unwrap(),
        Outcome::NoOldFile
    );
    // The reminder: an info line now, a warning after REMINDER_DAYS.
    let file = renamed_path(dir.path()).display().to_string();
    let before = log_lines_with(&file, "WeMailIt never deletes it");
    remind(dir.path(), NOW + REMINDER_DAYS * 86_400);
    assert_eq!(
        log_lines_with(&file, "WeMailIt never deletes it"),
        before + 1
    );
    assert!(log_text()
        .lines()
        .any(|l| l.contains(&file) && l.contains("WARN") && l.contains("days ago")));
    assert!(renamed_path(dir.path()).exists(), "never deleted");
    assert_no_values(None);
}

/// Every old schema version, 0 (a file the engine made but never wrote to)
/// to the last, is brought up to date on the copy and imported: rows from
/// before the search index and the calendars, items the old migrations drop
/// (with their totals counted again), the search documents written anew.
#[test]
fn every_old_schema_version_is_imported() {
    for version in 0..=latest() {
        let dir = TempDir::new();
        {
            let conn = legacy_at(&db_path(dir.path()), version);
            if version >= 1 {
                conn.execute_batch(&format!(
                    "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{{}}', 1);
                     INSERT INTO folders (id, account_id, path, name, selectable)
                     VALUES (1, 1, 'INBOX', 'INBOX', 1);
                     INSERT INTO conversations (id, account_id, subject_key) VALUES (1, 1, 'k');
                     INSERT INTO messages (id, account_id, folder_id, conversation_id, uid, seen,
                                           answered, flagged, deleted, draft, keywords_json,
                                           subject, from_json, to_json, cc_json,
                                           in_reply_to_json, references_json, size,
                                           has_attachments, snippet)
                     VALUES (1, 1, 1, 1, 1, 0, 0, 0, 0, 0, '[]', '{MARK} old',
                             '[{{\"name\":\"Zo\u{eb}\",\"address\":\"z@example.org\"}}]', '[]',
                             '[]', '[]', '[]', 10, 0, 'snip');
                     INSERT INTO message_refs (message_id, account_id, ref)
                     VALUES (1, 1, '<r@example.org>');"
                ))
                .unwrap();
                if version == 1 {
                    conn.execute_batch(
                        "INSERT INTO message_bodies (message_id, raw, fetched_at)
                         VALUES (1, x'41', 1);",
                    )
                    .unwrap();
                } else {
                    conn.execute_batch(
                        "INSERT INTO message_bodies (message_id, account_id, raw, size,
                                                     fetched_at, used_at)
                         VALUES (1, 1, x'41', 1, 1, 1);",
                    )
                    .unwrap();
                }
            }
            if version >= 8 {
                conn.execute_batch(
                    "INSERT INTO dav_collections (id, account_id, kind, host, href, href_key,
                                                  home, discovered_at)
                     VALUES (1, 1, 'contacts', 'h', '/c/', '/c/', '/', 1),
                            (2, 1, 'calendar', 'h', '/k/', '/k/', '/', 1);
                     INSERT INTO dav_items (id, collection_id, account_id, href, href_key, size,
                                            last_seen, raw)
                     VALUES (1, 1, 1, '/c/a', '/c/a', 4, 1, x'41'),
                            (2, 2, 1, '/k/a', '/k/a', 6, 1, x'42');",
                )
                .unwrap();
            }
        }
        let Outcome::Imported { record, renamed } =
            run(&dir, None).unwrap_or_else(|e| panic!("version {version}: {e:#}"))
        else {
            panic!("version {version}: not imported");
        };
        assert!(renamed, "version {version}");
        assert_eq!(record.legacy_version, i64::try_from(version).unwrap());
        let messages = i64::from(version >= 1);
        assert_eq!(
            mail_number(&dir, "SELECT count(*) FROM messages"),
            messages,
            "version {version}"
        );
        assert_eq!(
            mail_number(&dir, "SELECT count(*) FROM message_search"),
            messages,
            "version {version}"
        );
        assert_eq!(
            mail_number(&dir, "SELECT count(*) FROM message_bodies"),
            messages,
            "version {version}"
        );
        // Migration 9 drops address book items stored before the contacts
        // index, 10, 11 and 13 calendar items: the totals follow.
        let items = i64::from(version >= 9) + i64::from(version >= 13);
        let want = if version >= 8 { items } else { 0 };
        assert_eq!(
            mail_number(&dir, "SELECT count(*) FROM dav_items"),
            want,
            "version {version}"
        );
        assert_eq!(
            mail_number(
                &dir,
                "SELECT count(*) FROM dav_collections c
                  WHERE item_count <> (SELECT count(*) FROM dav_items i
                                        WHERE i.collection_id = c.id)
                     OR item_bytes <> (SELECT COALESCE(sum(size), 0) FROM dav_items i
                                        WHERE i.collection_id = c.id)"
            ),
            0,
            "version {version}"
        );
        assert_eq!(
            mail_number(&dir, "SELECT max(version) FROM schema_version"),
            mail_import::known_version().unwrap()
        );
    }
    assert_no_values(None);
}

// ---------------------------------------------------------------------------
// Files an old engine left mid-flight
// ---------------------------------------------------------------------------

/// The engine's stores run in WAL mode: changes not yet checkpointed into
/// the main file arrive; the main file and its WAL move together, unchanged.
#[test]
fn changes_still_in_the_write_ahead_log_arrive() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let conn = legacy_at(&db_path(&staging), latest());
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    fill_latest(&conn);
    for suffix in ["", "-wal"] {
        std::fs::copy(
            staging.join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    drop(conn);
    let expected = expected_rows(&staging);
    std::fs::remove_dir_all(&staging).unwrap();
    let main = file_bytes(&db_path(dir.path()));
    let wal = file_bytes(&dir.path().join(format!("{MAIL_DB_FILE_NAME}-wal")));
    assert_ne!(wal.len(), 0, "the WAL must hold uncheckpointed changes");

    let Outcome::Imported { renamed, .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert!(renamed);
    assert_tables(&expected, &dir);
    let new = renamed_path(dir.path());
    assert_eq!(file_bytes(&new), main, "the main file is unchanged");
    assert_eq!(
        file_bytes(&PathBuf::from(format!("{}-wal", new.display()))),
        wal,
        "the WAL moved with it, unchanged"
    );
    assert!(!dir.path().join(format!("{MAIL_DB_FILE_NAME}-wal")).exists());
    assert_no_values(None);
}

/// A store in rollback-journal mode, left by a crash in the middle of a
/// transaction: the copy is rolled back, so the half-done change does not
/// arrive, and the journal is renamed with the file.
#[test]
fn a_hot_rollback_journal_is_rolled_back_on_the_copy() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let staged = db_path(&staging);
    let conn = legacy_at(&staged, latest());
    fill_latest(&conn);
    conn.execute_batch("PRAGMA cache_size = 10;").unwrap();
    conn.execute_batch(
        "BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, name,
                                      raw, size, deleted_at)
         SELECT 7, 'h', 31, 'b', 'half-done', printf('%.300c', 'y'), x'00', 1, i FROM n;",
    )
    .unwrap();
    for suffix in ["", "-journal"] {
        std::fs::copy(
            staging.join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    conn.execute_batch("ROLLBACK;").unwrap();
    drop(conn);
    let main = file_bytes(&db_path(dir.path()));
    let journal = file_bytes(&dir.path().join(format!("{MAIL_DB_FILE_NAME}-journal")));
    assert!(!journal.is_empty(), "the journal must be hot");
    assert_ne!(
        main,
        file_bytes(&staged),
        "the main file must hold part of the change"
    );
    let expected = expected_rows(&staging);
    std::fs::remove_dir_all(&staging).unwrap();

    let Outcome::Imported { renamed, .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert!(renamed);
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM contact_deleted"), 1);
    assert_tables(&expected, &dir);
    let new = renamed_path(dir.path());
    assert_eq!(file_bytes(&new), main, "the main file is unchanged");
    assert_eq!(
        file_bytes(&PathBuf::from(format!("{}-journal", new.display()))),
        journal,
        "the journal moved with it, unchanged"
    );
    assert_no_values(None);
}

/// A `mail.db-journal` whose trailer names another file (a super-journal,
/// which SQLite deletes when it plays the journal back: see `tests/import.rs`,
/// `sqlite_deletes_the_file_a_hot_journal_names`) is refused before SQLite
/// opens the copy: the named file, the old files and the schema stay as they
/// were.
#[test]
fn a_journal_naming_another_file_is_refused() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let staged = db_path(&staging);
    let conn = legacy_at(&staged, latest());
    fill_latest(&conn);
    conn.execute_batch(
        "PRAGMA journal_mode = DELETE;
         PRAGMA cache_size = 10;
         BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, name,
                                      raw, size, deleted_at)
         SELECT 7, 'h', 31, 'b', 'half-done', printf('%.300c', 'y'), x'00', 1, i FROM n;",
    )
    .unwrap();
    for suffix in ["", "-journal"] {
        std::fs::copy(
            staging.join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{MAIL_DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    conn.execute_batch("ROLLBACK;").unwrap();
    drop(conn);
    std::fs::remove_dir_all(&staging).unwrap();
    let elsewhere =
        std::env::temp_dir().join(format!("wemailit-mail-marker-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let marker = elsewhere.join("mail-mj0123459AB");
    std::fs::write(&marker, b"a key").unwrap();
    let journal_path = dir.path().join(format!("{MAIL_DB_FILE_NAME}-journal"));
    common::name_super_journal(&journal_path, &marker);
    let main = file_bytes(&db_path(dir.path()));
    let journal = file_bytes(&journal_path);

    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("super-journal"), "{e}");
    assert!(marker.exists(), "the named file is still there");
    assert_untouched(&dir, &main);
    assert_eq!(file_bytes(&journal_path), journal);
    assert_lock_free(&dir);
    assert_no_values(Some(&e));
    std::fs::remove_dir_all(&elsewhere).unwrap();
}

// ---------------------------------------------------------------------------
// Failures and crashes
// ---------------------------------------------------------------------------

/// A failure at every point inside the transaction leaves the mail schema
/// empty and the file untouched; a copy left behind by a crash is removed;
/// the next start imports (in rounds of one search document, with the
/// progress line every few milliseconds).
#[test]
fn a_failure_at_any_point_before_the_commit_changes_nothing() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let expected = expected_rows(dir.path());

    for fault in [
        Fault::FailAfterTable("accounts"),
        Fault::FailAfterTable("messages"),
        Fault::FailAfterTable("dav_items"),
        Fault::FailAfterTable("draft_sent_copies"),
        Fault::FailDuringSearch,
        Fault::FailBeforeCommit,
    ] {
        let options = ImportOptions {
            fault: Some(fault),
            search_batch: 1,
            ..ImportOptions::default()
        };
        let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(e.contains("test fault"), "{e}");
        assert_untouched(&dir, &original);
        assert_lock_free(&dir);
        assert_no_values(Some(&e));
    }
    // Copies left behind by a crash during the copy (under the old fixed
    // name and under a run's own name) are removed first; another schema's
    // scratch directory is left alone.
    let run_dir = dir.path().join(format!(
        "{SCRATCH_DIR}-{}-0123456789abcdef",
        dir.mail_schema()
    ));
    let other = dir
        .path()
        .join(format!("{SCRATCH_DIR}-other_schema-0123456789abcdef"));
    for leftover in [dir.path().join(SCRATCH_DIR), run_dir.clone(), other.clone()] {
        std::fs::create_dir_all(&leftover).unwrap();
        std::fs::write(leftover.join(MAIL_DB_FILE_NAME), b"junk").unwrap();
    }

    let options = ImportOptions {
        search_batch: 1,
        heartbeat: Duration::from_millis(5),
        ..ImportOptions::default()
    };
    assert!(matches!(
        run_with(&dir, &options).unwrap(),
        Outcome::Imported { renamed: true, .. }
    ));
    assert_tables(&expected, &dir);
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM message_search"), 2);
    assert!(!dir.path().join(SCRATCH_DIR).exists() && !run_dir.exists());
    assert!(
        other.join(MAIL_DB_FILE_NAME).exists(),
        "another schema's copy"
    );
    std::fs::remove_dir_all(&other).unwrap();
    assert_eq!(names_starting(dir.path(), SCRATCH_DIR), 0);
    assert!(log_text().contains("still importing the old mail store"));
    assert_no_values(None);
}

/// A crash after the commit, before the rename: the next start renames
/// (never imports again); a crash between the main file's rename and a side
/// file's: the next start moves the side file too.
#[test]
fn a_crash_after_the_commit_is_finished_by_the_next_start() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let shm = dir.path().join(format!("{MAIL_DB_FILE_NAME}-shm"));
    std::fs::write(&shm, b"index").unwrap();
    let original = file_bytes(&db_path(dir.path()));

    let Outcome::Imported { record, renamed } = run(&dir, Some(Fault::StopAfterCommit)).unwrap()
    else {
        panic!("not imported");
    };
    assert!(!renamed);
    assert_eq!(record.renamed_to, imported_name(MAIL_DB_FILE_NAME, NOW));
    assert!(db_path(dir.path()).exists());
    let rows_before = mail_number(&dir, "SELECT count(*) FROM messages");

    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    assert!(!db_path(dir.path()).exists());
    assert!(!shm.exists());
    assert_eq!(
        mail_number(&dir, "SELECT count(*) FROM messages"),
        rows_before
    );
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM import_log"), 1);

    let new_shm = PathBuf::from(format!("{}-shm", renamed_path(dir.path()).display()));
    std::fs::rename(&new_shm, &shm).unwrap();
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert!(new_shm.exists() && !shm.exists());
    assert_no_values(None);
}

/// Going back to the previous version after an import, using it, then
/// starting this version again without emptying the mail schema: the server
/// refuses to start, names both ways out and changes nothing; moving the
/// file away (the first way) lets it start.
#[test]
fn a_different_mail_db_after_an_import_stops_the_start() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    assert!(matches!(
        run(&dir, None).unwrap(),
        Outcome::Imported { renamed: true, .. }
    ));
    std::fs::rename(renamed_path(dir.path()), db_path(dir.path())).unwrap();
    {
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE messages SET seen = 1 WHERE id = 22", [])
            .unwrap();
    }
    let changed = file_bytes(&db_path(dir.path()));
    let rows_before = mail_number(&dir, "SELECT count(*) FROM messages WHERE seen = 1");

    let e = format!("{:#}", run(&dir, None).unwrap_err());
    for want in [
        "different file",
        "does not choose",
        "To keep the mail store in PostgreSQL: move mail.db",
        "To use the file instead: empty the mail store's database schema",
        "Going Back",
    ] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert!(!e.contains("Nothing was changed"), "{e}");
    assert_eq!(file_bytes(&db_path(dir.path())), changed);
    assert!(!renamed_path(dir.path()).exists());
    assert_eq!(
        mail_number(&dir, "SELECT count(*) FROM messages WHERE seen = 1"),
        rows_before,
        "PostgreSQL was not changed"
    );
    assert_lock_free(&dir);
    assert_no_values(Some(&e));

    std::fs::rename(db_path(dir.path()), dir.path().join("mail.db.kept")).unwrap();
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
}

/// Two servers starting at once on the same data directory and mail schema:
/// one imports, the other waits (saying so) and finds it done.
#[test]
fn two_servers_starting_at_once_import_once() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let expected = expected_rows(dir.path());
    logs();
    let schema = dir.mail_schema().to_owned();
    let waiting = || log_lines_with(&schema, "waiting for it to finish");
    let before = waiting();
    let held = hold_import_lock(&dir);
    let options = ImportOptions {
        lock_wait_log: Duration::from_millis(300),
        ..ImportOptions::default()
    };
    let outcomes: Vec<Outcome> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..2)
            .map(|_| s.spawn(|| run_with(&dir, &options).unwrap()))
            .collect();
        let started = std::time::Instant::now();
        while waiting() < before + 2 {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the servers did not wait"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(handles.iter().all(|h| !h.is_finished()));
        unlock(&held, &dir);
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let imported = outcomes
        .iter()
        .filter(|o| matches!(o, Outcome::Imported { .. }))
        .count();
    assert_eq!(imported, 1, "{outcomes:?}");
    assert!(
        outcomes.contains(&Outcome::AlreadyImported(RenameOutcome::AlreadyRenamed)),
        "{outcomes:?}"
    );
    assert_tables(&expected, &dir);
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM import_log"), 1);
    assert_no_values(None);
}

/// A mail schema the engine already set up (a fresh start before the file
/// was put there): the file is ignored with a warning, left as it is.
#[test]
fn a_mail_schema_in_use_ignores_an_old_file() {
    let s = TestServer::new();
    latest_fixture(s.dir.path());
    let original = file_bytes(&db_path(s.dir.path()));
    let path = db_path(s.dir.path()).display().to_string();
    let before = log_lines_with(&path, "ignores it");
    let dir = s.into_dir();
    assert_eq!(run(&dir, None).unwrap(), Outcome::Ignored);
    assert_eq!(file_bytes(&db_path(dir.path())), original);
    assert_eq!(log_lines_with(&path, "ignores it"), before + 1);
    assert_no_values(None);
}

// ---------------------------------------------------------------------------
// Both imports in one start
// ---------------------------------------------------------------------------

/// An old server's `server.db` (never set up) at its last schema.
fn server_db(dir: &Path) {
    let mut conn =
        Connection::open(dir.join(wemailit_server::legacy_sqlite::DB_FILE_NAME)).unwrap();
    wemailit_server::legacy_sqlite::migrate(&mut conn).unwrap();
}

fn names_starting(dir: &Path, prefix: &str) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(prefix)
        })
        .count()
}

fn server_imports(dir: &TempDir) -> i64 {
    dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM import_log WHERE source = 'server.db'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    })
}

/// `server.db` and `mail.db` both next to empty schemas: one start imports
/// both (the server's first), renames both, and opens the engine on the
/// imported mail.
#[tokio::test]
async fn both_old_files_are_imported_in_one_start() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    small_fixture(dir.path());
    let state = AppState::open(dir.options(), keys(&dir));
    let state = state.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(server_imports(&dir), 1);
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(*) FROM import_log WHERE source = 'mail.db'"
        ),
        1
    );
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM messages"), 1);
    assert!(!dir.path().join("server.db").exists());
    assert!(!db_path(dir.path()).exists());
    assert_eq!(names_starting(dir.path(), "server.db.imported-"), 1);
    assert_eq!(names_starting(dir.path(), "mail.db.imported-"), 1);
    drop(state);
    assert_no_values(None);
}

/// A mail import that fails leaves the `server.db` import committed and the
/// server refusing with a plain message; the next start does not import the
/// server's file again; once the mail file is moved away, the server starts.
#[tokio::test]
async fn a_failed_mail_import_keeps_the_server_import() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    let garbage = format!("SQLite format 3\0{MARK} not really");
    std::fs::write(db_path(dir.path()), &garbage).unwrap();

    let e = format!(
        "{:#}",
        AppState::open(dir.options(), keys(&dir)).unwrap_err()
    );
    assert!(e.contains("cannot import the old mail store"), "{e}");
    assert!(e.contains("Nothing was changed in the mail store"), "{e}");
    assert_eq!(server_imports(&dir), 1, "the server's import is kept");
    assert!(!dir.path().join("server.db").exists());
    assert_eq!(names_starting(dir.path(), "server.db.imported-"), 1);
    assert_eq!(file_bytes(&db_path(dir.path())), garbage.as_bytes());
    assert_eq!(relations(&dir), 0);
    assert_no_values(Some(&e));

    let e = format!(
        "{:#}",
        AppState::open(dir.options(), keys(&dir)).unwrap_err()
    );
    assert!(e.contains("cannot import the old mail store"), "{e}");
    assert_eq!(server_imports(&dir), 1);

    std::fs::rename(db_path(dir.path()), dir.path().join("mail.db.kept")).unwrap();
    let state = AppState::open(dir.options(), keys(&dir));
    assert!(state.is_ok(), "{:#}", state.err().unwrap());
}

/// Something other than a file at `mail.db` (here a directory, as a link
/// would be) stops the start before the `server.db` import: that file keeps
/// its name and the server's schema stays empty.
#[tokio::test]
async fn a_mail_db_that_is_not_a_file_stops_the_start_before_the_server_import() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    std::fs::create_dir(db_path(dir.path())).unwrap();
    let e = format!(
        "{:#}",
        AppState::open(dir.options(), keys(&dir)).unwrap_err()
    );
    assert!(e.contains("not a regular file"), "{e}");
    assert!(dir.path().join("server.db").exists());
    assert_eq!(names_starting(dir.path(), "server.db.imported-"), 0);
    let tables: i64 = dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM pg_tables WHERE schemaname = current_schema()",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(tables, 0, "the server's schema is still empty");
    assert_no_values(Some(&e));
}

/// Tables in the server's own schema (0: nothing was created).
fn server_tables(dir: &TempDir) -> i64 {
    dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM pg_tables WHERE schemaname = current_schema()",
            [],
            |r| r.get(0),
        )
        .unwrap()
    })
}

/// Server options stating that `without` does not exist.
fn options_without(dir: &TempDir, without: OldFile) -> wemailit_server::ServerOptions {
    let mut options = dir.options();
    options.import.without = Some(without);
    options
}

/// Only `server.db`, both schemas empty: the start is refused before either
/// import, naming the missing `mail.db` and the way out; nothing changes.
#[tokio::test]
async fn only_server_db_refuses_to_start() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    let original = file_bytes(&dir.path().join("server.db"));
    let e = format!(
        "{:#}",
        AppState::open(dir.options(), keys(&dir)).unwrap_err()
    );
    assert!(e.contains("holds the old server.db but no mail.db"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert!(e.contains("Copy the old mail.db"), "{e}");
    assert!(e.contains("WEMAILIT_IMPORT_WITHOUT=mail.db"), "{e}");
    assert_eq!(file_bytes(&dir.path().join("server.db")), original);
    assert_eq!(names_starting(dir.path(), "server.db.imported-"), 0);
    assert_eq!(server_tables(&dir), 0);
    assert_eq!(relations(&dir), 0);
}

/// Only `mail.db`, both schemas empty: refused the same way, naming the
/// missing `server.db`; nothing changes and no setup code is issued.
#[tokio::test]
async fn only_mail_db_refuses_to_start() {
    logs();
    let dir = TempDir::new();
    small_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let mut options = dir.options();
    let codes = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = codes.clone();
    options.setup_code_sink = Arc::new(move |c: &str| sink.lock().unwrap().push(c.to_owned()));
    let e = format!("{:#}", AppState::open(options, keys(&dir)).unwrap_err());
    assert!(e.contains("holds the old mail.db but no server.db"), "{e}");
    assert!(e.contains("First Time Setup"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert!(e.contains("WEMAILIT_IMPORT_WITHOUT=server.db"), "{e}");
    assert!(codes.lock().unwrap().is_empty(), "no setup code");
    assert_eq!(file_bytes(&db_path(dir.path())), original);
    assert_eq!(names_starting(dir.path(), "mail.db.imported-"), 0);
    assert_eq!(server_tables(&dir), 0);
    assert_eq!(relations(&dir), 0);
    assert_no_values(Some(&e));
}

/// Neither file: the normal first start, nothing refused.
#[tokio::test]
async fn neither_old_file_starts_normally() {
    logs();
    let dir = TempDir::new();
    let state = AppState::open(dir.options(), keys(&dir));
    assert!(state.is_ok(), "{:#}", state.err().unwrap());
}

/// `WEMAILIT_IMPORT_WITHOUT=mail.db` with only `server.db`: the server's
/// file is imported alone and the mail store starts empty.
#[tokio::test]
async fn the_opt_out_imports_server_db_alone() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    let state = AppState::open(options_without(&dir, OldFile::MailDb), keys(&dir));
    let state = state.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(server_imports(&dir), 1);
    assert_eq!(names_starting(dir.path(), "server.db.imported-"), 1);
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM accounts"), 0);
    drop(state);
}

/// `WEMAILIT_IMPORT_WITHOUT=server.db` with only `mail.db`: the mail is
/// imported alone, and the log says plainly that there are no people and
/// First Time Setup will be offered (with its code).
#[tokio::test]
async fn the_opt_out_imports_mail_db_alone_and_says_setup_is_offered() {
    logs();
    let dir = TempDir::new();
    small_fixture(dir.path());
    let before = log_lines_with("WEMAILIT_IMPORT_WITHOUT=server.db", "First Time Setup");
    let mut options = options_without(&dir, OldFile::ServerDb);
    let codes = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = codes.clone();
    options.setup_code_sink = Arc::new(move |c: &str| sink.lock().unwrap().push(c.to_owned()));
    let state = AppState::open(options, keys(&dir));
    let state = state.unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(
        log_lines_with("WEMAILIT_IMPORT_WITHOUT=server.db", "First Time Setup"),
        before + 1
    );
    assert!(
        log_lines_with("WEMAILIT_IMPORT_WITHOUT=server.db", "WARN") > 0,
        "logged as a warning"
    );
    assert_eq!(codes.lock().unwrap().len(), 1, "setup is offered");
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM messages"), 1);
    assert_eq!(names_starting(dir.path(), "mail.db.imported-"), 1);
    drop(state);
    assert_no_values(None);
}

/// The opt-out naming a file that is there is refused, whatever else is
/// there; nothing changes.
#[tokio::test]
async fn the_opt_out_naming_a_present_file_is_refused() {
    logs();
    let dir = TempDir::new();
    server_db(dir.path());
    let e = format!(
        "{:#}",
        AppState::open(options_without(&dir, OldFile::ServerDb), keys(&dir)).unwrap_err()
    );
    assert!(
        e.contains("WEMAILIT_IMPORT_WITHOUT=server.db says there is no old server.db"),
        "{e}"
    );
    assert!(e.contains("Nothing was changed"), "{e}");
    assert!(dir.path().join("server.db").exists());
    assert_eq!(server_tables(&dir), 0);

    small_fixture(dir.path());
    let e = format!(
        "{:#}",
        AppState::open(options_without(&dir, OldFile::MailDb), keys(&dir)).unwrap_err()
    );
    assert!(
        e.contains("WEMAILIT_IMPORT_WITHOUT=mail.db says there is no old mail.db"),
        "{e}"
    );
    assert!(db_path(dir.path()).exists());
    assert_eq!(server_tables(&dir), 0);
    assert_eq!(relations(&dir), 0);
}

// ---------------------------------------------------------------------------
// Hostile files
// ---------------------------------------------------------------------------

/// Builds an old file at `version` (filled when it is the last), lets
/// `damage` change it, and expects the import to be refused within the
/// budget plus a margin, with `want` in the error, nothing changed and the
/// lock released.
fn refused_in_time(version: usize, damage: impl FnOnce(&Connection), want: &[&str]) -> String {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&db_path(dir.path()), version);
        if version == latest() {
            fill_latest(&conn);
        }
        damage(&conn);
    }
    let original = file_bytes(&db_path(dir.path()));
    let options = ImportOptions {
        limits: Limits {
            sqlite_time: BUDGET,
            ..ImportOptions::default().limits
        },
        time_per_gib: Duration::ZERO,
        ..ImportOptions::default()
    };
    let started = std::time::Instant::now();
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    let took = started.elapsed();
    assert!(
        took < BUDGET + Duration::from_secs(30),
        "refused only after {took:?}: {e}"
    );
    for w in want {
        assert!(e.contains(w), "{w:?} not in: {e}");
    }
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_untouched(&dir, &original);
    assert_lock_free(&dir);
    assert_no_values(Some(&e));
    e
}

/// A table turned into a view whose query never ends: refused as a view
/// before anything reads it.
#[test]
fn a_view_in_place_of_a_table_is_refused() {
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(&format!(
                "PRAGMA writable_schema = ON;
                 DELETE FROM sqlite_master
                  WHERE type IN ('index', 'trigger') AND tbl_name = 'contact_deleted';
                 UPDATE sqlite_master
                    SET type = 'view', rootpage = 0,
                        sql = 'CREATE VIEW contact_deleted AS SELECT x AS id FROM ({})'
                  WHERE name = 'contact_deleted';
                 PRAGMA writable_schema = OFF;",
                ENDLESS.replace('\'', "''")
            ))
            .unwrap();
        },
        &["holds a view (contact_deleted)"],
    );
}

/// A trigger the engine never made, and the search index's own trigger and
/// view with a body that never ends: refused before any migration runs.
#[test]
fn unknown_or_changed_triggers_and_views_are_refused() {
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(
                "CREATE TRIGGER extra AFTER INSERT ON accounts BEGIN DELETE FROM messages; END;",
            )
            .unwrap();
        },
        &["a trigger WeMailIt never made"],
    );
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(&format!(
                "DROP TRIGGER message_search_insert;
                 CREATE TRIGGER message_search_insert AFTER INSERT ON messages
                 BEGIN {ENDLESS}; END;"
            ))
            .unwrap();
        },
        &["trigger message_search_insert", "differs"],
    );
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(&format!(
                "DROP VIEW message_search_source;
                 CREATE VIEW message_search_source AS {ENDLESS};"
            ))
            .unwrap();
        },
        &["view message_search_source", "differs"],
    );
    // Version 8 (calendars): migration 9 would update `dav_collections`.
    refused_in_time(
        8,
        |c| {
            c.execute_batch(&format!(
                "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{{}}', 1);
                 CREATE TRIGGER \"{MARK} loop\" AFTER UPDATE ON dav_collections
                 BEGIN {ENDLESS}; END;"
            ))
            .unwrap();
        },
        &["a trigger WeMailIt never made"],
    );
}

/// A virtual table in place of a plain one, and the search index's FTS5
/// table made with other settings: refused before a module ever runs.
#[test]
fn virtual_tables_other_than_the_engines_are_refused() {
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(
                "DROP TABLE dav_consent;
                 CREATE VIRTUAL TABLE dav_consent USING fts5(owner, kind, at);",
            )
            .unwrap();
        },
        &["virtual table (dav_consent)"],
    );
    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(
                "DROP TABLE message_search;
                 CREATE VIRTUAL TABLE message_search
                 USING fts5(subject, people, body, account, tokenize = 'trigram');",
            )
            .unwrap();
        },
        &["table message_search", "differs"],
    );
}

/// The connection holding the import lock loses it while the file is checked
/// (here: released on purpose after the copy): the import stops before its
/// transaction, with a plain message, and nothing is changed.
#[test]
fn a_lost_import_lock_stops_before_the_load() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let e = format!(
        "{:#}",
        run(&dir, Some(Fault::LoseLockAfterCopy)).unwrap_err()
    );
    for want in ["holds the import lock", "was lost", "nothing was imported"] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert_untouched(&dir, &original);
    assert_lock_free(&dir);
    assert_no_values(Some(&e));
}

/// The case the docs describe: the import's own connection is gone (here the
/// server ended the session) while SQLite works on the copy. The lock check
/// fails on the dead connection and the import stops before its
/// transaction; the next start imports.
#[test]
fn a_lost_connection_stops_before_the_load() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let e = format!(
        "{:#}",
        run(&dir, Some(Fault::LoseConnectionAfterCopy)).unwrap_err()
    );
    for want in ["holds the import lock", "was lost", "nothing was imported"] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert_untouched(&dir, &original);
    assert_lock_free(&dir);
    assert_no_values(Some(&e));
    assert!(matches!(run(&dir, None).unwrap(), Outcome::Imported { .. }));
}

/// Another program set the mail schema up while the file was being checked
/// (an engine of another server on the same schema): refused with its own
/// message, without the general "the schema is still empty" (it is not),
/// and the file is untouched.
#[test]
fn a_schema_set_up_meanwhile_is_refused_with_its_own_message() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&db_path(dir.path()));
    let e = format!("{:#}", run(&dir, Some(Fault::SetUpBeforeLoad)).unwrap_err());
    assert!(e.contains("set the mail store's database schema"), "{e}");
    assert!(e.contains("the file was not imported"), "{e}");
    assert!(!e.contains("still empty"), "{e}");
    assert!(!e.contains("Nothing was changed in the mail store"), "{e}");
    assert_eq!(file_bytes(&db_path(dir.path())), original);
    assert!(!renamed_path(dir.path()).exists());
    // The schema set up meanwhile has no import_log (only an import makes it).
    assert_eq!(
        mail_number(
            &dir,
            "SELECT count(*) FROM pg_class
              WHERE oid = to_regclass('import_log')"
        ),
        0
    );
    assert_lock_free(&dir);
}

/// A value too long for a PostgreSQL index entry in a column that is a whole
/// key (here a folder path an older engine kept): refused before the load
/// with the table, column and row and the way on, never the value; nothing
/// changed.
#[test]
fn an_indexed_text_too_long_for_postgresql_is_refused_by_name() {
    let dir = TempDir::new();
    small_fixture(dir.path());
    {
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute(
            "INSERT INTO folders (id, account_id, path, name, selectable)
             VALUES (2, 1, ?1, 'Deep', 1)",
            [format!("{MARK}/{}", "d".repeat(2100))],
        )
        .unwrap();
    }
    let original = file_bytes(&db_path(dir.path()));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    for want in [
        "table folders, row 2 (SQLite rowid), column path",
        "more than the 2000 bytes PostgreSQL keeps",
        "Nothing was imported",
        "DELETE FROM folders WHERE rowid = 2",
        "move mail.db out of the data directory",
    ] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));
}

/// An import that committed but stopped before the rename (as a crash
/// there leaves it).
fn imported_not_renamed(dir: &TempDir) {
    latest_fixture(dir.path());
    assert!(matches!(
        run(dir, Some(Fault::StopAfterCommit)).unwrap(),
        Outcome::Imported { renamed: false, .. }
    ));
    assert!(db_path(dir.path()).exists());
}

/// The mail import's own rename branches at the next start: the new name
/// taken by another file (left alone, warned), a changed import record
/// (nothing moved, warned), and a rename that fails (warned, tried again at
/// the next start, which then finishes it).
#[test]
fn the_mail_imports_rename_branches() {
    // Taken by another file.
    let dir = TempDir::new();
    imported_not_renamed(&dir);
    std::fs::write(renamed_path(dir.path()), b"someone else's").unwrap();
    let file = renamed_path(dir.path()).display().to_string();
    let before = log_lines_with(&file, "its new name is taken");
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::TargetTaken)
    );
    assert_eq!(log_lines_with(&file, "its new name is taken"), before + 1);
    assert!(db_path(dir.path()).exists());
    assert_eq!(file_bytes(&renamed_path(dir.path())), b"someone else's");

    // A changed record.
    let dir = TempDir::new();
    imported_not_renamed(&dir);
    dir.mail_sql(|c| {
        c.execute("UPDATE import_log SET renamed_to = '../elsewhere'", ())
            .unwrap();
    });
    let before = log_lines_with("old mail store", "names files WeMailIt never uses");
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Failed)
    );
    assert_eq!(
        log_lines_with("old mail store", "names files WeMailIt never uses"),
        before + 1
    );
    assert!(db_path(dir.path()).exists());
    assert!(!dir.path().parent().unwrap().join("elsewhere").exists());

    // A rename that fails: the file is held open without sharing (Windows)
    // or the directory is read-only (Unix).
    let dir = TempDir::new();
    imported_not_renamed(&dir);
    let before = log_lines_with("old mail store was imported", "renaming it failed");
    {
        let _hold = block_rename(dir.path());
        assert_eq!(
            run(&dir, None).unwrap(),
            Outcome::AlreadyImported(RenameOutcome::Failed)
        );
    }
    assert_eq!(
        log_lines_with("old mail store was imported", "renaming it failed"),
        before + 1
    );
    assert!(db_path(dir.path()).exists());
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert!(!db_path(dir.path()).exists());
    assert!(renamed_path(dir.path()).exists());
}

/// Makes renaming `mail.db` in `dir` fail until the returned guard drops.
#[cfg(windows)]
fn block_rename(dir: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(db_path(dir))
        .unwrap()
}

/// Makes renaming `mail.db` in `dir` fail until the returned guard drops.
#[cfg(unix)]
fn block_rename(dir: &Path) -> impl Drop {
    /// Gives the directory its permissions back.
    use std::os::unix::fs::PermissionsExt as _;
    struct ReadOnly(PathBuf);
    impl Drop for ReadOnly {
        fn drop(&mut self) {
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    ReadOnly(dir.to_path_buf())
}

/// A side file whose new name is taken stays under its old name, said in a
/// warning naming both paths; the outcome is `TargetTaken`, not `Renamed`.
#[test]
fn a_side_file_whose_new_name_is_taken_is_reported() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    // An empty journal: not hot, copied and renamed with the file.
    let journal = dir.path().join(format!("{MAIL_DB_FILE_NAME}-journal"));
    std::fs::write(&journal, b"").unwrap();
    assert!(matches!(
        run(&dir, Some(Fault::StopAfterCommit)).unwrap(),
        Outcome::Imported { renamed: false, .. }
    ));
    let taken = dir
        .path()
        .join(format!("{}-journal", imported_name(MAIL_DB_FILE_NAME, NOW)));
    std::fs::write(&taken, b"another journal").unwrap();
    let shown = journal.display().to_string();
    let before = log_lines_with(&shown, "its new name is taken by another file");
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::TargetTaken)
    );
    assert_eq!(
        log_lines_with(&shown, "its new name is taken by another file"),
        before + 1
    );
    assert!(log_text()
        .lines()
        .any(|l| l.contains(&shown) && l.contains(&taken.display().to_string())));
    assert!(!db_path(dir.path()).exists(), "the main file is renamed");
    assert!(renamed_path(dir.path()).exists());
    assert!(journal.exists(), "the side file stays");
    assert_eq!(file_bytes(&taken), b"another journal");
}

/// An id the PostgreSQL sequences could not go past (above 2^62), in a row
/// or as SQLite's high-water mark: refused with a plain message.
#[test]
fn an_id_near_the_end_of_the_range_is_refused() {
    let big = i64::MAX;
    refused_in_time(
        latest(),
        |c| {
            let changed = c
                .execute(
                    "UPDATE accounts SET id = ?1 WHERE id = (SELECT max(id) FROM accounts)",
                    [big],
                )
                .unwrap();
            assert_eq!(changed, 1);
        },
        &["table accounts", "2^62"],
    );
    refused_in_time(
        latest(),
        |c| {
            let changed = c
                .execute(
                    "UPDATE sqlite_sequence SET seq = ?1 WHERE name = 'accounts'",
                    [big],
                )
                .unwrap();
            assert_eq!(changed, 1);
        },
        &["table accounts", "high-water mark"],
    );
}

/// The search index's own tables (FTS5's shadow tables) filled with garbage:
/// the import never reads through the index, so it still succeeds and the
/// search documents are written anew from the messages. One of those tables
/// with other SQL is refused before anything runs.
#[test]
fn a_broken_search_index_is_never_read() {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&db_path(dir.path()), latest());
        fill_latest(&conn);
        conn.execute_batch(
            "UPDATE message_search_data SET block = x'ffffffffffffffffffffffff';
             INSERT OR REPLACE INTO message_search_config (k, v) VALUES ('version', 99);
             DELETE FROM message_search_docsize;
             DELETE FROM message_search_idx;",
        )
        .unwrap();
        // SQLite itself now fails to read the index.
        assert!(conn
            .query_row(
                "SELECT count(*) FROM message_search WHERE message_search MATCH 'x'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .is_err());
    }
    let Outcome::Imported { .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert_eq!(mail_number(&dir, "SELECT count(*) FROM message_search"), 2);
    assert_no_values(None);

    refused_in_time(
        latest(),
        |c| {
            c.execute_batch(
                "PRAGMA writable_schema = ON;
                 UPDATE sqlite_master
                    SET sql = replace(sql, 'block BLOB', 'block BLOB DEFAULT (zeroblob(1))')
                  WHERE name = 'message_search_data';
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
        },
        &["table message_search_data", "differs"],
    );
}

/// A CHECK that makes every row slow (a CHECK cannot hold a subquery, but
/// it can be expensive) on enough rows that an old migration (9 updates
/// every address book) would take hours: SQLite is interrupted once the time
/// budget is spent.
#[test]
fn an_endless_query_is_stopped_by_the_time_budget() {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&db_path(dir.path()), 8);
        conn.execute_batch(
            "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{}', 1);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO dav_collections (account_id, kind, host, href, href_key, home,
                                          discovered_at)
             SELECT 1, 'contacts', 'h', '/c/' || i, '/c/' || i, '/', 1 FROM n;",
        )
        .unwrap();
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master
                SET sql = replace(sql, 'discovered_at  INTEGER NOT NULL',
                    'discovered_at  INTEGER NOT NULL CHECK (length(printf(''%.*c'', 3000000, ''x'')) > 0)')
              WHERE name = 'dav_collections';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }
    let options = ImportOptions {
        limits: Limits {
            sqlite_time: BUDGET,
            ..ImportOptions::default().limits
        },
        time_per_gib: Duration::ZERO,
        ..ImportOptions::default()
    };
    let started = std::time::Instant::now();
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    let took = started.elapsed();
    assert!(e.contains("the time allowed"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert!(
        took < BUDGET + Duration::from_secs(30),
        "stopped only after {took:?}"
    );
    assert!(took >= BUDGET, "stopped before the budget: {took:?}");
    assert_eq!(relations(&dir), 0);
    assert_lock_free(&dir);
}

/// A value larger than allowed is refused with its table, column and row; a
/// file larger than allowed before it is copied.
#[test]
fn values_and_files_larger_than_allowed_are_refused() {
    let dir = TempDir::new();
    let rowid = {
        let conn = legacy_at(&db_path(dir.path()), latest());
        fill_latest(&conn);
        conn.execute(
            "INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href,
                                          name, raw, size, deleted_at)
             VALUES (7, 'h', 31, 'b', 'x', 'n', zeroblob(2000000), 2000000, 1)",
            [],
        )
        .unwrap();
        conn.last_insert_rowid()
    };
    let original = file_bytes(&db_path(dir.path()));
    let options = ImportOptions {
        limits: Limits {
            value_bytes: 600_000,
            ..ImportOptions::default().limits
        },
        ..ImportOptions::default()
    };
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    for want in [
        "table contact_deleted",
        &format!("row {rowid} (SQLite rowid)"),
        "column raw",
        "2000000 bytes",
    ] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));

    let options = ImportOptions {
        limits: Limits {
            file_bytes: 100_000,
            ..ImportOptions::default().limits
        },
        ..ImportOptions::default()
    };
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    assert!(e.contains("more than the 100000 bytes"), "{e}");
    assert_untouched(&dir, &original);
}

/// Not a database, a directory in place of the file, a newer schema, a file
/// with a second name (a hard link): refused, nothing changed.
#[test]
fn damaged_or_linked_files_are_refused() {
    let dir = TempDir::new();
    std::fs::write(db_path(dir.path()), format!("{MARK} not a database")).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(relations(&dir), 0);
    assert_no_values(Some(&e));

    let dir = TempDir::new();
    std::fs::create_dir(db_path(dir.path())).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("not a regular file"), "{e}");
    assert_eq!(relations(&dir), 0);

    refused_in_time(
        latest(),
        |c| c.pragma_update(None, "user_version", 99).unwrap(),
        &["newer than this server"],
    );

    let dir = TempDir::new();
    let other = dir.path().join("elsewhere.db");
    {
        let conn = legacy_at(&other, latest());
        fill_latest(&conn);
    }
    std::fs::hard_link(&other, db_path(dir.path())).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("2 names (hard links)"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(relations(&dir), 0);
}

/// A symbolic link at the old name is refused (never followed).
#[cfg(unix)]
#[test]
fn a_linked_old_file_is_refused() {
    let dir = TempDir::new();
    let other = dir.path().join("elsewhere.db");
    {
        let conn = legacy_at(&other, latest());
        fill_latest(&conn);
    }
    std::os::unix::fs::symlink(&other, db_path(dir.path())).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("not a regular file"), "{e}");
    assert_eq!(relations(&dir), 0);
}

// ---------------------------------------------------------------------------
// An engine-made store, through the API, before and after
// ---------------------------------------------------------------------------

const SEARCH: &str = "/api/v1/mail/search";
const QUERY: &str = "/api/v1/mail/contacts/query";
const CALENDARS: &str = "/api/v1/mail/calendars";
/// The week of 6 January 2025 (UTC).
const WEEK: &str = "/api/v1/mail/calendars/events?from=1736121600&to=1736726400&timeZone=UTC";

fn card(version: &str, lines: &[&str]) -> Vec<u8> {
    let mut out = format!("BEGIN:VCARD\r\nVERSION:{version}\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

fn ics(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
    out.push_str("BEGIN:VEVENT\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    out.into_bytes()
}

/// Ada's address book (a person and a list) and calendar (a series).
async fn ada_dav() -> FakeContacts {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let book = f.add_book("personal", "Personal");
    f.put_card(
        &book,
        "mira.vcf",
        &card(
            "3.0",
            &[
                "UID:mira-1",
                "FN:Mira Okaf\u{f6}r",
                "N:Okaf\u{f6}r;Mira;;;",
                "EMAIL:mira@okafor.example",
            ],
        ),
    );
    f.put_card(
        &book,
        "team.vcf",
        &card(
            "4.0",
            &[
                "UID:team-1",
                "KIND:group",
                "FN:Design Team",
                "MEMBER:urn:uuid:mira-1",
                "MEMBER:mailto:studio@example.org",
            ],
        ),
    );
    let work = f.add_calendar("work", "Work", Some("#3366CC"));
    f.put_event(
        &work,
        "standup.ics",
        &ics(&[
            "UID:standup",
            "DTSTART;TZID=Europe/Berlin:20250106T100000",
            "DTEND;TZID=Europe/Berlin:20250106T101500",
            "RRULE:FREQ=DAILY;COUNT=5",
            "SUMMARY:Caf\u{e9} Stand-up",
            "BEGIN:VALARM",
            "TRIGGER:-PT10M",
            "ACTION:DISPLAY",
            "END:VALARM",
        ]),
    );
    f
}

/// Mail options that trust the fakes (as `mailfake::start_full` makes them).
fn options_for(fakes: &mailfake::MailFakes, dav: &FakeContacts) -> MailOptions {
    let roots = vec![
        fakes.imap.certificate_der().to_vec(),
        fakes.smtp.certificate_der().to_vec(),
        dav.certificate_der().to_vec(),
    ];
    MailOptions {
        test_hooks: TestHooks::trust_roots(&roots)
            .unwrap()
            .with_sieve_port(mailfake::closed_port())
            .with_dav_port(dav.port()),
        ..MailOptions::default()
    }
}

/// Starts a sync at `path` and waits for it to end.
async fn sync_at(c: &mut Client<'_>, path: &str) {
    let r = c.send(Method::POST, path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..400 {
        let state = c.get(path).await.json();
        if state["state"] == "finished" {
            assert_eq!(state["outcome"], "synced", "{state}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the sync at {path} did not end");
}

/// What Ada sees: every folder's conversations, each conversation, each
/// message's body, searches (accents, a phrase), contacts with a list's
/// members, the calendars and a week, a saved draft.
async fn what_ada_sees(c: &mut Client<'_>, account: &str, draft: &str) -> Vec<(String, Json)> {
    let mut out: Vec<(String, Json)> = Vec::new();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let mut folder_ids: Vec<String> = folders
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap().to_owned())
        .collect();
    folder_ids.sort();
    for folder in folder_ids {
        let page = c
            .get(&format!("/api/v1/mail/folders/{folder}/conversations"))
            .await
            .json();
        for conv in page["items"].as_array().unwrap() {
            let id = conv["id"].as_str().unwrap();
            let detail = c.get(&format!("/api/v1/mail/conversations/{id}")).await;
            assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
            let detail = detail.json();
            for m in detail["messages"].as_array().unwrap() {
                let mid = m["id"].as_str().unwrap();
                let body = c.get(&format!("/api/v1/mail/messages/{mid}/body")).await;
                out.push((
                    format!("body of {mid}"),
                    json!({ "status": body.status.as_u16(), "body": body.body }),
                ));
            }
            out.push((format!("conversation {id}"), detail));
        }
        out.push((format!("folder {folder}"), page));
    }
    for q in [
        "Quarterly",
        "creme",
        "Cr\u{e8}me",
        "zoe",
        "\"caf\u{e9} cr\u{e8}me\"",
        "\"creme cafe\"",
    ] {
        let r = c.post(SEARCH, &json!({ "q": q })).await;
        assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.body);
        out.push((format!("search {q}"), r.json()));
    }
    let contacts = c.post(QUERY, &json!({})).await.json();
    for item in contacts["items"].as_array().unwrap() {
        let id = item["id"].as_str().unwrap();
        let r = c.get(&format!("/api/v1/mail/contacts/{id}")).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        out.push((format!("contact {id}"), r.json()));
    }
    out.push(("contacts".to_owned(), contacts));
    out.push((
        "contacts named okafor".to_owned(),
        c.post(QUERY, &json!({ "q": "okafor" })).await.json(),
    ));
    let calendars = c.get(CALENDARS).await.json();
    out.push((
        "calendars".to_owned(),
        calendars["accounts"][0]["calendars"].clone(),
    ));
    out.push(("week".to_owned(), c.get(WEEK).await.json()));
    let r = c.get(&format!("/api/v1/mail/messages/{draft}/draft")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    out.push(("draft".to_owned(), r.json()));
    out
}

/// Copies the mail schema's rows into a new `mail.db` at the last SQLite
/// schema, as an old engine would have kept the same store (its search
/// index filled by its triggers; its item totals added to by them, so they
/// are wrong until the import counts them again).
fn export_to_mail_db(dir: &TempDir, to: &Path) {
    let rows: Vec<Rows> =
        dir.mail_sql(|c| mail_import::TABLES.iter().map(|t| pg_rows(c, t)).collect());
    let mut conn = legacy_at(to, latest());
    conn.execute_batch("DELETE FROM meta;").unwrap();
    let tx = conn.transaction().unwrap();
    for (table, rows) in mail_import::TABLES.iter().zip(rows) {
        let cols = sqlite_columns(table);
        let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "INSERT INTO \"{}\" ({}) VALUES ({})",
            table.name,
            cols.join(", "),
            marks.join(", ")
        );
        for row in rows {
            tx.execute(
                &sql,
                rusqlite::params_from_iter(row.into_iter().map(Cell::into_sqlite)),
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
}

/// A store the engine made through the API (synced mail with accents and a
/// cached body, a saved draft, an address book with a list, a calendar with
/// a series and its reminder) goes out to `mail.db` and comes back through
/// the import: Ada sees exactly the same through the API.
#[tokio::test]
async fn an_engine_made_store_reads_the_same_after_the_import() {
    logs();
    let dav = ada_dav().await;
    let (fakes, s) = mailfake::start_with_contacts(&dav).await;
    fakes.imap.add_message(
        "INBOX",
        "<cafe@example.org>",
        "Caf\u{e9} cr\u{e8}me with Zo\u{eb}",
        "Rendez-vous chez Zo\u{eb} pour un caf\u{e9} cr\u{e8}me.",
    );
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    sync_at(
        &mut c,
        &format!("/api/v1/mail/accounts/{account}/contacts/sync"),
    )
    .await;
    sync_at(
        &mut c,
        &format!("/api/v1/mail/accounts/{account}/calendars/sync"),
    )
    .await;
    let saved = c
        .post(
            &format!("/api/v1/mail/accounts/{account}/drafts"),
            &json!({ "subject": "Brouillon cr\u{e8}me", "text": "Pour Zo\u{eb}." }),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let draft = saved.json()["messageId"].as_str().unwrap().to_owned();

    // Read once, so every body is cached; then what Ada sees.
    what_ada_sees(&mut c, &account, &draft).await;
    let before = what_ada_sees(&mut c, &account, &draft).await;
    let found = before
        .iter()
        .find(|(k, _)| k == "search creme")
        .map(|(_, v)| v["total"].as_i64().unwrap_or(0))
        .unwrap();
    assert!(found >= 1, "the search finds the accented message");
    let messages_before = mail_number(&s.dir, "SELECT count(*) FROM messages");
    drop(c);

    // The server stops; its mail store goes out to `mail.db`; the mail
    // schema is emptied (as after going back); the server starts again.
    let dir = s.into_dir();
    export_to_mail_db(&dir, &db_path(dir.path()));
    let schema = dir.mail_schema().to_owned();
    dir.sql(move |c| {
        c.batch(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
            .unwrap();
    });
    assert_eq!(relations(&dir), 0);
    let s = TestServer::builder()
        .mail(options_for(&fakes, &dav))
        .dir(dir)
        .build();
    assert!(!db_path(s.dir.path()).exists());
    assert_eq!(
        mail_number(
            &s.dir,
            "SELECT count(*) FROM import_log WHERE source = 'mail.db'"
        ),
        1
    );
    assert_eq!(
        mail_number(&s.dir, "SELECT count(*) FROM messages"),
        messages_before
    );
    assert_eq!(
        mail_number(&s.dir, "SELECT count(*) FROM message_search"),
        messages_before
    );

    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after = what_ada_sees(&mut c, &account, &draft).await;
    assert_eq!(before.len(), after.len());
    for ((what, want), (_, got)) in before.iter().zip(&after) {
        assert_eq!(want, got, "{what}");
    }

    assert_import_logs_nothing_personal();
    drop(fakes);
}

/// Nothing of the mail or the password in the log; the import's own lines
/// carry no address, subject, body, contact or calendar text.
fn assert_import_logs_nothing_personal() {
    let text = log_text();
    assert!(
        !text.contains(ADA_PASSWORD),
        "a mailbox password was logged"
    );
    for line in text.lines().filter(|l| {
        l.contains("wemailit_server::import")
            || l.contains("old mail store")
            || l.contains("imported")
    }) {
        assert!(!line.contains('@'), "an address was logged: {line}");
        for word in [
            "cr\u{e8}me",
            "Caf\u{e9}",
            "Zo\u{eb}",
            "Brouillon",
            "Quarterly",
            "numbers are",
        ] {
            assert!(!line.contains(word), "mail text was logged: {line}");
        }
        for word in ["Okaf", "Mira", "Design Team", "Stand-up"] {
            assert!(
                !line.contains(word),
                "a contact or event was logged: {line}"
            );
        }
    }
}

/// The SQLite file of the engine-made store in `dir` (not `mail.db`: the
/// server must not import it while the engine writes it).
fn engine_store(dir: &Path) -> PathBuf {
    dir.join("engine-store.sqlite")
}

/// A store the real SQLite engine wrote through the server's API (synced
/// mail with accents and a cached body, a saved draft, an address book with
/// a list, a calendar with a series and its reminder, the search index its
/// triggers filled) becomes `mail.db`; the next start imports it into
/// PostgreSQL: every row arrives as the PostgreSQL store writes it, the
/// search documents are built anew, and Ada sees exactly the same lists,
/// conversations, bodies, searches (accents, phrases), contacts, calendars
/// and draft through the API. (Vacation Reply lives in the mail server's
/// Sieve script, not in the store.)
#[tokio::test]
async fn a_store_the_sqlite_engine_wrote_reads_the_same_after_the_import() {
    logs();
    let dav = ada_dav().await;
    let dir = TempDir::new();
    let file = engine_store(dir.path());
    let (fakes, s) = mailfake::start_full(
        wemailit_core::testing::FakeSmtpOptions::default(),
        Some(&dav),
        {
            let file = file.clone();
            move |o| MailOptions {
                test_hooks: o.test_hooks.with_sqlite_store(file),
                ..o
            }
        },
        |b| b.dir(dir),
    )
    .await;
    fakes.imap.add_message(
        "INBOX",
        "<cafe@example.org>",
        "Caf\u{e9} cr\u{e8}me with Zo\u{eb}",
        "Rendez-vous chez Zo\u{eb} pour un caf\u{e9} cr\u{e8}me.",
    );
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    sync_at(
        &mut c,
        &format!("/api/v1/mail/accounts/{account}/contacts/sync"),
    )
    .await;
    sync_at(
        &mut c,
        &format!("/api/v1/mail/accounts/{account}/calendars/sync"),
    )
    .await;
    let saved = c
        .post(
            &format!("/api/v1/mail/accounts/{account}/drafts"),
            &json!({ "subject": "Brouillon cr\u{e8}me", "text": "Pour Zo\u{eb}." }),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let draft = saved.json()["messageId"].as_str().unwrap().to_owned();

    // Read once, so every body is cached; then what Ada sees.
    what_ada_sees(&mut c, &account, &draft).await;
    let before = what_ada_sees(&mut c, &account, &draft).await;
    for (q, at_least) in [("search creme", 1), ("search \"caf\u{e9} cr\u{e8}me\"", 1)] {
        let found = before
            .iter()
            .find(|(k, _)| k == q)
            .map(|(_, v)| v["total"].as_i64().unwrap_or(0))
            .unwrap();
        assert!(found >= at_least, "{q} finds the accented message");
    }
    drop(c);

    // The server stops. Its store was the SQLite file all along: the mail
    // schema was never used.
    let dir = s.into_dir();
    assert_eq!(relations(&dir), 0, "the SQLite engine kept the store");
    // The engine's file becomes `mail.db`, as an older server left it (its
    // write-ahead log folded in first, so the expected rows can be read).
    {
        let conn = Connection::open(&file).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, i64::try_from(latest()).unwrap());
        let searchable: i64 = conn
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert!(searchable >= 2, "the synced mail is in the file");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }
    for suffix in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{suffix}", file.display()));
        if side.exists() {
            std::fs::remove_file(side).unwrap();
        }
    }
    std::fs::rename(&file, db_path(dir.path())).unwrap();
    let expected = expected_rows(dir.path());
    let messages_before = i64::try_from(expected[3].len()).unwrap();

    // The next start, on PostgreSQL, imports it.
    let s = TestServer::builder()
        .mail(options_for(&fakes, &dav))
        .dir(dir)
        .build();
    assert!(!db_path(s.dir.path()).exists());
    assert_eq!(
        mail_number(
            &s.dir,
            "SELECT count(*) FROM import_log WHERE source = 'mail.db'"
        ),
        1
    );
    assert_tables(&expected, &s.dir);
    assert_eq!(
        mail_number(&s.dir, "SELECT count(*) FROM message_search"),
        messages_before
    );

    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after = what_ada_sees(&mut c, &account, &draft).await;
    assert_eq!(before.len(), after.len());
    for ((what, want), (_, got)) in before.iter().zip(&after) {
        assert_eq!(want, got, "{what}");
    }

    assert_import_logs_nothing_personal();
    drop(fakes);
}
