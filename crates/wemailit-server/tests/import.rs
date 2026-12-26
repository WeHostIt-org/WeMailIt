//! The import of an old SQLite `server.db` into the server's PostgreSQL
//! schema (`wemailit_server::import`): every row of every table arrives
//! identical (from the latest SQLite schema and from two older ones), ids
//! and sequences carry over, a failure or crash at any point leaves either an
//! empty schema and the untouched file or a finished import that the next
//! start completes, two servers starting at once import once, a hostile or
//! damaged file is refused with its table, column and row id but never a
//! value, and a person from the old file signs in afterwards with their
//! password, two-step code and session intact. Every log line of the whole
//! test binary is captured and checked for the fixture's values.

#![allow(clippy::too_many_lines)]

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::http::StatusCode;
use common::{totp, Client, TempDir, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::json;
use wemailit_server::import::server::{
    import_at_start, remind, Fault, ImportOptions, Outcome, REMINDER_DAYS, TABLES,
};
use wemailit_server::import::{imported_name, Kind, RenameOutcome, Table, MAX_IMPORTED_ID};
use wemailit_server::legacy_sqlite::{self, DB_FILE_NAME, MIGRATIONS};
use wemailit_server::store;
use wemailit_server::store_pg_schema::BASELINE_TABLES;
use wemailit_sql::rusqlite::{self, params, Connection};
use wemailit_sql::{Value, ValueRef};

/// The tests' clock (as `common::Builder`'s).
const NOW: i64 = 1_800_000_000;

/// Every distinctive text value of the fixtures contains this; no log line
/// and no error may.
const MARK: &str = "Fixture-Value-Marker";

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
            .with_max_level(tracing::Level::TRACE)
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

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A new old-style database at `path` with the first `version` migrations.
fn legacy_at(path: &Path, version: usize) -> Connection {
    let mut conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    for (i, sql) in MIGRATIONS.iter().take(version).enumerate() {
        let tx = conn.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
            .unwrap();
        tx.commit().unwrap();
    }
    conn
}

fn every_byte() -> Vec<u8> {
    (0..=255u8).collect()
}

fn marked(s: &str) -> String {
    format!("{MARK} {s}")
}

/// Rows for every table at the latest SQLite schema, with edge values:
/// largest and smallest integers, empty strings and blobs, NULLs, blobs with
/// every byte value, long and non-ASCII text, rowids out of order.
fn fill_latest(conn: &Connection) {
    let long = format!(
        "{MARK} {}",
        "Zo\u{eb} \u{65e5}\u{672c} \u{1f980} ".repeat(20_000)
    );
    conn.execute(
        "UPDATE setup_state SET code_hash = ?1, code_failures = ?2, code_created_at = ?3,
                completed_at = ?4 WHERE id = 1",
        params![every_byte(), i64::MAX, i64::MIN, 1_700_000_000],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO setup_sessions (token_hash, created_at, expires_at) VALUES (?1, 0, ?2)",
        params![vec![0u8; 32], i64::MAX],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO setup_sessions (token_hash, created_at, expires_at) VALUES (x'', -1, 1)",
        [],
    )
    .unwrap();
    for (id, email, name, role, disabled, origin, provisional, reset_by) in [
        (
            1,
            "ada@example.com",
            marked("Ada"),
            "administrator",
            0,
            None,
            0,
            None,
        ),
        (
            7,
            "zoe@example.org",
            long.clone(),
            "user",
            1,
            Some("mailbox_login"),
            0,
            Some(String::new()),
        ),
        (
            9_000_000,
            "pro@example.net",
            String::new(),
            "user",
            0,
            Some("single_sign_on"),
            1,
            Some(marked("admin@example.com")),
        ),
    ] {
        conn.execute(
            "INSERT INTO users (id, public_id, email, name, role, disabled,
                                two_step_setup_required, created_at, updated_at, origin,
                                two_step_reset_at, two_step_reset_by, provisional)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                id,
                format!("u{id}"),
                email,
                name,
                role,
                disabled,
                1_600_000_000 + id,
                i64::MAX,
                origin,
                if reset_by.is_some() {
                    Some(5_i64)
                } else {
                    None
                },
                reset_by,
                provisional
            ],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO password_credentials (user_id, phc, changed_at) VALUES (1, ?1, 3)",
        [marked("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA")],
    )
    .unwrap();
    // Rowids out of order: `seq` takes them.
    for (rowid, token, user, kind, method, ip, second, label) in [
        (
            77,
            every_byte(),
            1,
            "standard",
            "local_accounts",
            None,
            "code",
            marked("Firefox On Linux"),
        ),
        (
            3,
            vec![1u8; 32],
            7,
            "recovery",
            "recovery",
            Some("2001:db8::1"),
            "none",
            String::new(),
        ),
    ] {
        conn.execute(
            "INSERT INTO sessions (rowid, token_hash, user_id, kind, created_at, last_seen_at,
                                   idle_timeout, expires_at, client_ip, method,
                                   verified_endpoint, second_step, public_id, label,
                                   confirmed_until)
             VALUES (?1, ?2, ?3, ?4, 1, 2, 3, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                rowid,
                token,
                user,
                kind,
                i64::MAX,
                ip,
                method,
                if rowid == 3 {
                    Some(marked("imap.example.com:993"))
                } else {
                    None
                },
                second,
                format!("s{rowid}"),
                label,
                i64::MIN
            ],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO server_settings (id, settings, updated_at) VALUES (1, ?1, 4)",
        [json!({ "language": "en-US", "theme": "dark", "note": marked("\u{e9}") }).to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO mail_server (id, kind, mailcow_host, imap, smtp, sieve_host, dav_url,
                                  updated_at, private_network)
         VALUES (1, 'mailcow', ?1, NULL, '', NULL, NULL, 5, 1)",
        [marked("mail.example.com")],
    )
    .unwrap();
    for method in ["local_accounts", "mailbox_login", "single_sign_on"] {
        conn.execute(
            "INSERT INTO sign_in_methods (method, settings, updated_at) VALUES (?1, ?2, 6)",
            params![
                method,
                json!({ "enabled": true, "m": marked(method) }).to_string()
            ],
        )
        .unwrap();
    }
    for (id, slug, verified) in [(2, "authentik", 1), (5, "google", 0)] {
        conn.execute(
            "INSERT INTO sso_providers (id, public_id, slug, position, provider_type,
                                        button_name, issuer, client_id, scopes, email_claim,
                                        admin_group, new_people, require_verified_email,
                                        created_at, updated_at, private_network,
                                        issuer_changed_at, client_id_changed_at)
             VALUES (?1, ?2, ?3, ?1, ?3, ?4, ?5, ?6, 'openid email', 'email', ?7, 'automatic',
                     ?8, 7, 8, ?8, ?9, NULL)",
            params![
                id,
                format!("p{id}"),
                slug,
                marked("Sign In"),
                format!("https://{slug}.example.com/"),
                marked("client"),
                if id == 2 {
                    Some(marked("admins"))
                } else {
                    None
                },
                verified,
                if id == 2 { Some(9_i64) } else { None }
            ],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO encrypted_secrets (name, key_id, algorithm, nonce, ciphertext, updated_at)
         VALUES ('mailcow_api_key', 'k1', 'aes-256-gcm', ?1, ?2, 9)",
        params![vec![7u8; 12], every_byte()],
    )
    .unwrap();
    // AUTOINCREMENT: the high-water mark (1000) is above the ids left.
    for (id, actor_user, ip) in [(5, Some(1), Some("203.0.113.9")), (6, None, None)] {
        conn.execute(
            "INSERT INTO audit_log (id, at, actor_user_id, actor, action, client_ip, details)
             VALUES (?1, ?2, ?3, ?4, 'auth.login', ?5, ?6)",
            params![
                id,
                1_700_000_000 + id,
                actor_user,
                marked("ada@example.com"),
                ip,
                json!({ "target": marked("t\u{fc}r"), "count": 2 }).to_string()
            ],
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE sqlite_sequence SET seq = 1000 WHERE name = 'audit_log'",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                   ciphertext, updated_at, verified_endpoint, version)
         VALUES ('u1', 1, ?1, 'imap', 'k1', 'aes-256-gcm', ?2, ?3, 10, NULL, ?4)",
        params![i64::MAX, vec![9u8; 12], every_byte(), i64::MIN],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                   ciphertext, updated_at, verified_endpoint, version)
         VALUES ('u1', 1, -4, 'smtp', 'k1', 'aes-256-gcm', ?1, x'', 10, ?2, 3)",
        params![vec![9u8; 12], marked("smtp.example.com:587")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pending_sign_ins (rowid, token_hash, user_id, kind, method,
                                       verified_endpoint, stage, second_step, required_for,
                                       codes_reason, client_ip, label, created_at, expires_at,
                                       relink_allowance_id, relink_provider_id, relink_issuer,
                                       relink_client_id, relink_subject, relink_email)
         VALUES (12, ?1, 1, 'standard', 'single_sign_on', NULL, 'codes', 'code',
                 'administrators', 'none_left', '198.51.100.7', ?2, 11, ?3, 44, 'p2', ?4, ?5,
                 ?6, ?7)",
        params![
            vec![2u8; 32],
            marked("Edge"),
            i64::MAX,
            marked("https://authentik.example.com/"),
            marked("client"),
            marked("subject"),
            marked("ada@example.com")
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO two_step_credentials (user_id, key_id, algorithm, nonce, ciphertext,
                                           last_step, created_at, last_used_at)
         VALUES (1, 'k1', 'aes-256-gcm', ?1, ?2, ?3, 12, NULL)",
        params![vec![3u8; 12], every_byte(), i64::MAX],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO two_step_pending_secrets (user_id, owner_hash, key_id, algorithm, nonce,
                                               ciphertext, created_at, expires_at)
         VALUES (7, ?1, 'k1', 'aes-256-gcm', ?2, ?3, 13, 14)",
        params![every_byte(), vec![4u8; 12], vec![0u8; 0]],
    )
    .unwrap();
    for code in [every_byte(), vec![0xff; 32]] {
        conn.execute(
            "INSERT INTO recovery_codes (user_id, code_hash, created_at) VALUES (1, ?1, 15)",
            [code],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO trusted_browsers (rowid, token_hash, public_id, user_id, label, client_ip,
                                       created_at, expires_at, last_used_at)
         VALUES (5, ?1, 'tb5', 1, ?2, NULL, 16, 17, ?3)",
        params![every_byte(), marked("Safari"), i64::MAX],
    )
    .unwrap();
    conn.execute(
        "UPDATE two_step_settings SET ask_after_mailbox_login = 0, ask_after_single_sign_on = 1,
                allow_trusted_browsers = 0, updated_at = 18 WHERE id = 1",
        [],
    )
    .unwrap();
    // A link first (its trigger clears allowances and removal records of the
    // person), then the rest for other people.
    conn.execute(
        "INSERT INTO sso_identities (id, user_id, provider_id, issuer, client_id, subject,
                                     created_at, last_used_at, relinked)
         VALUES (31, 9000000, 'p2', 'https://authentik.example.com/', ?1, ?2, 19, NULL, 1)",
        params![marked("client"), marked("subject-\u{1f980}")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sso_relink_allowances (id, user_id, provider_id, issuer, client_id,
                                            created_by, created_by_user_id, created_at,
                                            expires_at)
         VALUES (8, 7, 'p2', 'https://authentik.example.com/', ?1, ?2, 1, 20, 21)",
        params![marked("client"), marked("ada@example.com")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, last_sign_in_at, unlinked_at,
                                       relink_cancelled_at, relink_cancelled_by)
         VALUES (7, 'p2', NULL, 22, 23, ?1)",
        [marked("ada@example.com")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sso_invitations (id, public_id, provider_id, issuer, client_id, email, name,
                                      created_by, created_by_user_id, created_at, expires_at,
                                      claimed_by)
         VALUES (4, 'inv4', 'p5', 'https://google.example.com/', ?1, 'new@example.com', ?2, ?3,
                 NULL, 24, 25, 9000000)",
        params![marked("client"), marked("Neu"), marked("ada@example.com")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sso_removed_identities (id, user_id, provider_id, issuer, client_id,
                                             subject, removed_at)
         VALUES (?1, 7, 'p5', 'https://google.example.com/', ?2, ?3, 26)",
        params![MAX_IMPORTED_ID, marked("client"), marked("old-subject")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO mail_sync_choices (user_id, choice, updated_at) VALUES (1, 'manual', 27)",
        [],
    )
    .unwrap();
}

/// An old `server.db` at the latest SQLite schema in `dir`, filled.
fn latest_fixture(dir: &Path) {
    let conn = legacy_at(&dir.join(DB_FILE_NAME), MIGRATIONS.len());
    fill_latest(&conn);
}

/// The schema of the sending release (migrations 1 to 3): an administrator,
/// a person created by Mailbox Login, a password session and a Mailbox Login
/// session (which migration 4 ends), a stored mail password.
fn fixture_v3(dir: &Path) {
    let conn = legacy_at(&dir.join(DB_FILE_NAME), 3);
    conn.execute_batch(&format!(
        "UPDATE setup_state SET completed_at = 100 WHERE id = 1;
         INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
         VALUES (1, 'u1', 'ada@example.com', '{MARK} Ada', 'administrator', 1, 1),
                (2, 'u2', 'mbx@example.com', '', 'user', 2, 2);
         INSERT INTO password_credentials (user_id, phc, changed_at) VALUES (1, '{MARK} phc', 1);
         INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at, idle_timeout,
                               expires_at, client_ip, method)
         VALUES (x'01', 1, 'standard', 1, 1, 60, 9999999999, NULL, 'local_accounts'),
                (x'02', 2, 'standard', 1, 1, 60, 9999999999, '10.0.0.1', 'mailbox_login');
         INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                   ciphertext, updated_at)
         VALUES ('u1', 1, 3, 'imap', 'k1', 'aes-256-gcm', x'00ff', x'0102', 5);
         INSERT INTO audit_log (at, actor, action, details) VALUES (1, 'setup', 'setup.completed', '{{}}');
         INSERT INTO server_settings (id, settings, updated_at) VALUES (1, '{{\"language\":\"de\"}}', 1);"
    ))
    .unwrap();
}

/// The schema just after single sign-on worked (migrations 1 to 6): two-step
/// rows, an identity link, a provider.
fn fixture_v6(dir: &Path) {
    let conn = legacy_at(&dir.join(DB_FILE_NAME), 6);
    conn.execute_batch(&format!(
        "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
         VALUES (1, 'u1', 'ada@example.com', '{MARK} Ada', 'administrator', 1, 1, NULL),
                (4, 'u4', 'sso@example.com', 'S', 'user', 300, 2, 'single_sign_on');
         INSERT INTO sso_providers (id, public_id, slug, position, provider_type, button_name,
                                    issuer, client_id, scopes, email_claim, new_people,
                                    require_verified_email, created_at, updated_at)
         VALUES (3, 'p3', 'kc', 0, 'keycloak', 'KC', 'https://kc.example.com/', 'c', 'openid',
                 'email', 'automatic', 1, 200, 250);
         INSERT INTO sso_identities (id, user_id, provider_id, issuer, client_id, subject,
                                     created_at)
         VALUES (2, 4, 'p3', 'https://kc.example.com/', 'c', '{MARK} sub', 301);
         INSERT INTO two_step_credentials (user_id, key_id, algorithm, nonce, ciphertext,
                                           last_step, created_at)
         VALUES (1, 'k1', 'aes-256-gcm', x'0a0b', x'ffee', 99, 3);
         INSERT INTO recovery_codes (user_id, code_hash, created_at) VALUES (1, x'aa', 4);
         INSERT INTO trusted_browsers (token_hash, public_id, user_id, label, created_at,
                                       expires_at)
         VALUES (x'bb', 'tb1', 1, '{MARK} Edge', 5, 6);
         INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at, idle_timeout,
                               expires_at, method, second_step, label)
         VALUES (x'cc', 1, 'standard', 1, 1, 60, 9999999999, 'local_accounts', 'code', 'L');
         INSERT INTO audit_log (at, actor, action, details)
         VALUES (1, 'a', 'settings.sign_in.updated', '{{\"providers\":{{\"removed\":[]}}}}');"
    ))
    .unwrap();
}

// ---------------------------------------------------------------------------
// Reading rows on both sides (independently of the importer)
// ---------------------------------------------------------------------------

type Rows = Vec<Vec<Value>>;

fn key_order(table: &Table, sqlite: bool) -> String {
    table
        .key
        .iter()
        .map(|k| {
            let c = table.columns.iter().find(|c| c.name == *k).unwrap();
            match (c.kind, sqlite) {
                (Kind::Text, true) => format!("{k} COLLATE BINARY"),
                (Kind::Text, false) => format!("{k} COLLATE \"C\""),
                _ => (*k).to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn sqlite_rows(conn: &Connection, table: &Table) -> Rows {
    let cols: Vec<&str> = table
        .columns
        .iter()
        .map(|c| if c.from_rowid { "rowid" } else { c.name })
        .collect();
    let sql = format!(
        "SELECT {} FROM {} ORDER BY {}",
        cols.join(", "),
        table.name,
        key_order(table, true)
    );
    let mut stmt = conn.prepare(&sql).unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        out.push(
            (0..cols.len())
                .map(|i| match row.get_ref(i).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => Value::Integer(n),
                    rusqlite::types::ValueRef::Text(t) => {
                        Value::Text(String::from_utf8(t.to_vec()).unwrap())
                    }
                    rusqlite::types::ValueRef::Blob(b) => Value::Blob(b.to_vec()),
                    rusqlite::types::ValueRef::Real(_) => panic!("no reals in the fixtures"),
                })
                .collect(),
        );
    }
    out
}

/// A column of the old file that a later migration drops, after the import.
const DROPPED: (&str, &str) = ("two_step_settings", "ask_after_single_sign_on");

/// The rows as imported. The later migrations run right after it: the entry
/// migration 13 adds to the audit log is left out, and a dropped column reads
/// as null.
fn pg_rows(conn: &wemailit_sql::Conn, table: &Table) -> Rows {
    let cols: Vec<&str> = table
        .columns
        .iter()
        .map(|c| {
            if (table.name, c.name) == DROPPED {
                "NULL::bigint"
            } else {
                c.name
            }
        })
        .collect();
    let sql = format!(
        "SELECT {} FROM {} {} ORDER BY {}",
        cols.join(", "),
        table.name,
        if table.name == "audit_log" {
            "WHERE actor <> 'server update'"
        } else {
            ""
        },
        key_order(table, false)
    );
    conn.query_map(&sql, (), |r| {
        (0..cols.len())
            .map(|i| {
                Ok(match r.get_ref(i)? {
                    ValueRef::Bool(b) => Value::Integer(i64::from(b)),
                    other => other.to_owned_value(),
                })
            })
            .collect()
    })
    .unwrap()
}

/// The rows the old file holds after its own migrations (on a copy).
fn expected_rows(fixture_dir: &Path) -> Vec<Rows> {
    let scratch = fixture_dir.join("expected.db");
    std::fs::copy(fixture_dir.join(DB_FILE_NAME), &scratch).unwrap();
    let mut conn = Connection::open(&scratch).unwrap();
    legacy_sqlite::migrate(&mut conn).unwrap();
    let rows = TABLES.iter().map(|t| sqlite_rows(&conn, t)).collect();
    drop(conn);
    std::fs::remove_file(&scratch).unwrap();
    rows
}

/// Compares every table, leaving out `skip` columns (table, column).
fn assert_same(expected: &[Rows], dir: &TempDir, skip: &[(&str, &str)]) {
    let actual: Vec<Rows> = dir.sql(|c| TABLES.iter().map(|t| pg_rows(c, t)).collect());
    // Migration 13 changed the two-step rule of a server that never saved it.
    let made_optional: bool = dir.sql(|c| {
        c.query_row(
            "SELECT EXISTS (SELECT 1 FROM two_step_settings WHERE made_optional_at IS NOT NULL)",
            (),
            |r| r.get(0),
        )
        .unwrap()
    });
    let mut skip = skip.to_vec();
    skip.push(DROPPED);
    if made_optional {
        skip.push(("sign_in_methods", "settings"));
    }
    for ((table, want), got) in TABLES.iter().zip(expected).zip(&actual) {
        assert_eq!(want.len(), got.len(), "row count of {}", table.name);
        let strip = |rows: &Rows| -> Rows {
            rows.iter()
                .map(|r| {
                    r.iter()
                        .zip(table.columns)
                        .filter(|(_, c)| !skip.contains(&(table.name, c.name)))
                        .map(|(v, _)| v.clone())
                        .collect()
                })
                .collect()
        };
        // `Value`'s Debug hides contents, so compare and name the table only.
        assert!(strip(want) == strip(got), "rows of {} differ", table.name);
    }
}

fn file_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

/// Relations in the test schema (0: nothing was created).
fn relations(dir: &TempDir) -> i64 {
    dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM pg_class
              WHERE relnamespace = (SELECT oid FROM pg_namespace WHERE nspname = current_schema())",
            (),
            |r| r.get(0),
        )
        .unwrap()
    })
}

fn renamed_path(dir: &Path) -> PathBuf {
    dir.join(imported_name(DB_FILE_NAME, NOW))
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
    import_at_start(dir.path(), &dir.database(), NOW, options)
}

/// Settings for this test's schema at a port where nothing listens: an
/// import that connects fails, so `Ok` proves it did not connect.
fn unreachable(dir: &TempDir) -> wemailit_sql::PgConfig {
    let schema = dir.database().schema().unwrap().to_owned();
    wemailit_sql::PgConfig::new("127.0.0.1", 1, "wemailit", "wemailit")
        .with_schema(&schema)
        .with_connect_timeout(std::time::Duration::from_secs(5))
}

/// The import lock of this test's schema (the key `store` uses).
fn import_lock(dir: &TempDir) -> i64 {
    let schema = dir.database().schema().unwrap().to_owned();
    wemailit_sql::lock_key(&format!("wemailit.server.import/{schema}"))
}

/// Holds the import lock of `dir`'s schema on a connection of its own until
/// the returned connection is dropped or [`unlock`] is called.
fn hold_import_lock(dir: &TempDir) -> wemailit_sql::Conn {
    let conn = wemailit_sql::Conn::connect(&dir.database()).unwrap();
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

/// Log lines that contain `needle` (this test's path or schema, so lines of
/// other tests in the binary do not count).
fn log_lines_with(needle: &str, text: &str) -> usize {
    log_text()
        .lines()
        .filter(|l| l.contains(needle) && l.contains(text))
        .count()
}

fn sequence_last(dir: &TempDir, table: &str, column: &str) -> Option<i64> {
    let (table, column) = (table.to_owned(), column.to_owned());
    dir.sql(move |c| {
        c.query_row(
            "SELECT pg_sequence_last_value(pg_get_serial_sequence(?1, ?2)::regclass)",
            wemailit_sql::params![table, column],
            |r| r.get(0),
        )
        .unwrap()
    })
}

// ---------------------------------------------------------------------------
// The description matches both schemas
// ---------------------------------------------------------------------------

/// `TABLES` names every table of the last SQLite schema with exactly its
/// columns, and every table the PostgreSQL baseline makes, with its columns
/// in order, their types, primary keys and identity columns.
#[test]
fn the_table_list_matches_both_schemas() {
    let mut conn = Connection::open_in_memory().unwrap();
    legacy_sqlite::migrate(&mut conn).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite%'
             ORDER BY name",
        )
        .unwrap();
    let mut sqlite_tables: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut ours: Vec<String> = TABLES.iter().map(|t| t.name.to_owned()).collect();
    ours.sort();
    sqlite_tables.sort();
    assert_eq!(ours, sqlite_tables);
    for table in TABLES {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap();
        let mut found: Vec<String> = stmt
            .query_map([table.name], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut described: Vec<String> = table
            .columns
            .iter()
            .filter(|c| !c.from_rowid)
            .map(|c| c.name.to_owned())
            .collect();
        found.sort();
        described.sort();
        assert_eq!(described, found, "columns of {}", table.name);

        // Every old table is STRICT: the declared type is exact, and so is
        // the primary key, which is the read order.
        let mut stmt = conn
            .prepare("SELECT name, type, pk FROM pragma_table_info(?1) ORDER BY cid")
            .unwrap();
        let info: Vec<(String, String, i64)> = stmt
            .query_map([table.name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (name, ty, _) in &info {
            let column = table.columns.iter().find(|c| c.name == *name).unwrap();
            let want = match column.kind {
                Kind::Int | Kind::Bool | Kind::IntFlag => "INTEGER",
                Kind::Text => "TEXT",
                Kind::Blob => "BLOB",
            };
            assert_eq!(ty, want, "SQLite type of {}.{name}", table.name);
        }
        let mut pk: Vec<(i64, String)> = info
            .iter()
            .filter(|(_, _, pk)| *pk > 0)
            .map(|(n, _, pk)| (*pk, n.clone()))
            .collect();
        pk.sort();
        let pk: Vec<&str> = pk.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(pk, table.key, "SQLite primary key of {}", table.name);
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table.name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            sql.contains("AUTOINCREMENT"),
            table.autoincrement,
            "AUTOINCREMENT of {}",
            table.name
        );
    }

    let Some(db) = wemailit_sql::testing::TestDb::or_skip("import_table_list") else {
        return;
    };
    let schema = db.schema().to_owned();
    wemailit_sql::testing::off_runtime(|| {
        let c = db.connect().unwrap();
        c.batch(BASELINE_TABLES).unwrap();
        let tables: Vec<String> = c
            .query_map(
                "SELECT tablename::text FROM pg_tables WHERE schemaname::text = ?1
                  ORDER BY tablename",
                [schema.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ours, tables);
        for table in TABLES {
            let columns: Vec<(String, String, bool)> = c
                .query_map(
                    "SELECT column_name::text, data_type::text, is_identity::text = 'YES'
                       FROM information_schema.columns
                      WHERE table_schema::text = ?1 AND table_name::text = ?2
                      ORDER BY ordinal_position",
                    [schema.as_str(), table.name],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let described: Vec<(String, String, bool)> = table
                .columns
                .iter()
                .map(|col| {
                    let ty = match col.kind {
                        Kind::Int => "bigint",
                        Kind::Bool => "boolean",
                        Kind::IntFlag => "smallint",
                        Kind::Text => "text",
                        Kind::Blob => "bytea",
                    };
                    (
                        col.name.to_owned(),
                        ty.to_owned(),
                        table.identity.contains(&col.name),
                    )
                })
                .collect();
            assert_eq!(described, columns, "columns of {}", table.name);
            let key: Vec<String> = c
                .query_map(
                    "SELECT a.attname::text
                       FROM pg_index i
                       JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)
                      WHERE i.indrelid = (?1 || '.' || ?2)::regclass AND i.indisprimary
                      ORDER BY array_position(i.indkey::int2[], a.attnum)",
                    [schema.as_str(), table.name],
                    |r| r.get(0),
                )
                .unwrap();
            // The read order is the primary key (`seq` columns only order
            // the server's own lists).
            let described: Vec<String> = table.key.iter().map(|k| (*k).to_owned()).collect();
            assert_eq!(described, key, "key of {}", table.name);
            // `replaces_on`: exactly the tables the baseline gives a default row.
            let rows: i64 = c
                .query_row(&format!("SELECT count(*) FROM {}", table.name), (), |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(
                rows > 0,
                table.replaces_on.is_some(),
                "default row of {}",
                table.name
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Fidelity
// ---------------------------------------------------------------------------

/// The latest schema with edge values in every table: every row arrives
/// identical, the file is renamed (never deleted), sequences continue after
/// the highest ids (and after SQLite's AUTOINCREMENT high-water mark), and
/// the triggers work afterwards.
#[test]
fn every_row_of_the_latest_schema_arrives_identical() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let expected = expected_rows(dir.path());

    let outcome = run(&dir, None).unwrap();
    let Outcome::Imported { record, renamed } = outcome else {
        panic!("not imported: {outcome:?}");
    };
    assert!(renamed);
    assert_eq!(record.source, DB_FILE_NAME);
    assert_eq!(
        record.legacy_version,
        i64::try_from(MIGRATIONS.len()).unwrap()
    );
    assert_eq!(record.finished_at, NOW);
    assert_same(&expected, &dir, &[]);

    // Renamed, byte for byte, never deleted; the old name is free.
    assert!(!dir.path().join(DB_FILE_NAME).exists());
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    assert!(!dir.path().join("import-tmp").exists(), "the copy is gone");

    // Sequences: past the largest id, past the AUTOINCREMENT mark, past the rowids.
    assert_eq!(sequence_last(&dir, "users", "id"), Some(9_000_000));
    // The two-step rule stays: this log has no First Time Setup entry, so
    // migration 13 adds none of its own.
    assert_eq!(sequence_last(&dir, "audit_log", "id"), Some(1000));
    assert_eq!(sequence_last(&dir, "sessions", "seq"), Some(77));
    assert_eq!(sequence_last(&dir, "pending_sign_ins", "seq"), Some(12));
    assert_eq!(
        sequence_last(&dir, "sso_removed_identities", "id"),
        Some(MAX_IMPORTED_ID)
    );
    // An empty table's sequence starts at 1.
    dir.sql(|c| {
        let id: i64 = c
            .query_row(
                "INSERT INTO sso_providers (public_id, slug, position, provider_type,
                         button_name, issuer, client_id, scopes, email_claim, new_people,
                         require_verified_email, created_at, updated_at)
                 VALUES ('p9', 's9', 9, 'google', 'b', 'i', 'c', 's', 'e', 'automatic', TRUE, 1, 1)
                 RETURNING id",
                (),
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, 6, "after the largest provider id (5)");
        let id: i64 = store::insert_user(
            c,
            &store::NewUser {
                public_id: "u-new",
                email: "new-person@example.com",
                name: "New",
                role: store::Role::User,
                two_step_setup_required: false,
            },
            NOW,
        )
        .unwrap();
        assert_eq!(id, 9_000_001);
        store::audit(
            c,
            &store::NewAudit {
                actor_user_id: None,
                actor: "system",
                action: "test.after_import",
                client_ip: None,
                details: json!({}),
            },
            NOW,
        )
        .unwrap();
        let id: i64 = c
            .query_row("SELECT max(id) FROM audit_log", (), |r| r.get(0))
            .unwrap();
        assert_eq!(id, 1001, "ids of pruned entries are never handed out again");
        // The triggers are in force: a new person with the invited address
        // uses up the unclaimed invitations (this one is claimed: kept).
        let before: i64 = c
            .query_row("SELECT count(*) FROM sso_invitations", (), |r| r.get(0))
            .unwrap();
        assert_eq!(before, 1);
        c.execute("UPDATE sso_invitations SET claimed_by = NULL", ())
            .unwrap();
        store::insert_user(
            c,
            &store::NewUser {
                public_id: "u-invited",
                email: "new@example.com",
                name: "Invited",
                role: store::Role::User,
                two_step_setup_required: false,
            },
            NOW,
        )
        .unwrap();
        let after: i64 = c
            .query_row("SELECT count(*) FROM sso_invitations", (), |r| r.get(0))
            .unwrap();
        assert_eq!(after, 0, "the trigger fired after the import");
        // Disabling a person deletes their stored mail passwords (trigger).
        c.execute("UPDATE users SET disabled = TRUE WHERE id = 1", ())
            .unwrap();
        let left: i64 = c
            .query_row("SELECT count(*) FROM mail_secrets", (), |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    });

    // A second start finds no old file (it was renamed) and does nothing,
    // without connecting (nothing listens where `unreachable` points).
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
    assert_no_values(None);
}

/// A database from the sending release (schema 3): the import runs the old
/// migrations on its copy first (the Mailbox Login session ends, the person
/// without a password is marked as created by Mailbox Login), then copies.
#[test]
fn a_database_from_schema_3_is_migrated_then_imported() {
    let dir = TempDir::new();
    fixture_v3(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let expected = expected_rows(dir.path());
    let Outcome::Imported { record, .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert_eq!(record.legacy_version, 3);
    // Migration 5 gives sessions a random public id: compared apart.
    assert_same(&expected, &dir, &[("sessions", "public_id")]);
    dir.sql(|c| {
        let (n, id_len): (i64, i64) = c
            .query_row(
                "SELECT count(*), min(length(public_id)) FROM sessions",
                (),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((n, id_len), (1, 24), "the Mailbox Login session ended");
        let origin: Option<String> = c
            .query_row("SELECT origin FROM users WHERE id = 2", (), |r| r.get(0))
            .unwrap();
        assert_eq!(origin.as_deref(), Some("mailbox_login"));
    });
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    assert_no_values(None);
}

/// A database from just after single sign-on (schema 6).
#[test]
fn a_database_from_schema_6_is_migrated_then_imported() {
    let dir = TempDir::new();
    fixture_v6(dir.path());
    let expected = expected_rows(dir.path());
    let Outcome::Imported { record, .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert_eq!(record.legacy_version, 6);
    assert_same(&expected, &dir, &[]);
    assert_eq!(sequence_last(&dir, "sso_identities", "id"), Some(2));
    assert_eq!(sequence_last(&dir, "sso_relink_allowances", "id"), None);
    assert_no_values(None);
}

/// An old file in WAL mode with changes not yet checkpointed: the copy gets
/// the WAL, so they arrive; the original files are not changed.
#[test]
fn changes_still_in_the_write_ahead_log_arrive() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let conn = legacy_at(&staging.join(DB_FILE_NAME), MIGRATIONS.len());
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    fill_latest(&conn);
    // The files as a crashed old server would leave them: main file plus WAL.
    for suffix in ["", "-wal"] {
        std::fs::copy(
            staging.join(format!("{DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    drop(conn);
    std::fs::remove_dir_all(&staging).unwrap();
    let main = file_bytes(&dir.path().join(DB_FILE_NAME));
    let wal = file_bytes(&dir.path().join(format!("{DB_FILE_NAME}-wal")));
    assert_ne!(wal.len(), 0, "the WAL must hold uncheckpointed changes");

    let Outcome::Imported { renamed, .. } = run(&dir, None).unwrap() else {
        panic!("not imported");
    };
    assert!(renamed);
    let users: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM users", (), |r| r.get(0))
            .unwrap()
    });
    assert_eq!(users, 3, "rows only in the WAL arrived");
    let new = renamed_path(dir.path());
    assert_eq!(
        file_bytes(&new),
        main,
        "the original main file is unchanged"
    );
    assert_eq!(
        file_bytes(&PathBuf::from(format!("{}-wal", new.display()))),
        wal,
        "the WAL moved with it, unchanged"
    );
    assert!(!dir.path().join(format!("{DB_FILE_NAME}-wal")).exists());
    assert_no_values(None);
}

// ---------------------------------------------------------------------------
// Failures and crashes
// ---------------------------------------------------------------------------

fn assert_untouched(dir: &TempDir, original: &[u8]) {
    assert_eq!(relations(dir), 0, "nothing is left in PostgreSQL");
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), original);
    assert!(!renamed_path(dir.path()).exists());
}

/// A failure in the middle of the copy, and one just before the commit,
/// leave PostgreSQL empty and the file untouched; the next start imports.
#[test]
fn a_failure_before_the_commit_changes_nothing_and_the_next_start_imports() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let expected = expected_rows(dir.path());

    for fault in [
        Fault::FailAfterTable("setup_state"),
        Fault::FailAfterTable("audit_log"),
        Fault::FailAfterTable("mail_sync_choices"),
        Fault::FailBeforeCommit,
    ] {
        let e = format!("{:#}", run(&dir, Some(fault)).unwrap_err());
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(e.contains("test fault"), "{e}");
        assert_untouched(&dir, &original);
        assert_no_values(Some(&e));
    }
    // A copy left behind by a crash during the copy is replaced.
    std::fs::create_dir_all(dir.path().join("import-tmp")).unwrap();
    std::fs::write(dir.path().join("import-tmp").join(DB_FILE_NAME), b"junk").unwrap();

    assert!(matches!(
        run(&dir, None).unwrap(),
        Outcome::Imported { renamed: true, .. }
    ));
    assert_same(&expected, &dir, &[]);
    assert!(!dir.path().join("import-tmp").exists());
}

/// A crash after the commit, before the rename: the next start renames
/// (never imports again). A crash after the main file was renamed but not
/// its side files: the next start moves them too.
#[test]
fn a_crash_after_the_commit_is_finished_by_the_next_start() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let shm = dir.path().join(format!("{DB_FILE_NAME}-shm"));
    std::fs::write(&shm, b"index").unwrap();
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));

    let Outcome::Imported { record, renamed } = run(&dir, Some(Fault::StopAfterCommit)).unwrap()
    else {
        panic!("not imported");
    };
    assert!(!renamed);
    assert_eq!(record.renamed_to, imported_name(DB_FILE_NAME, NOW));
    assert!(dir.path().join(DB_FILE_NAME).exists());
    let rows_before: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM audit_log", (), |r| r.get(0))
            .unwrap()
    });

    // Restart: renamed now, not imported again.
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    assert!(!dir.path().join(DB_FILE_NAME).exists());
    assert!(!shm.exists());
    let rows_after: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM audit_log", (), |r| r.get(0))
            .unwrap()
    });
    assert_eq!(rows_before, rows_after);

    // As if the crash came between the two renames: the side file follows.
    let new_shm = PathBuf::from(format!("{}-shm", renamed_path(dir.path()).display()));
    std::fs::rename(&new_shm, &shm).unwrap();
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert!(new_shm.exists() && !shm.exists());

    // A different file put at the old name later: the start is refused and
    // the file left alone (see `a_changed_old_file_after_an_import_stops_the_start`).
    let other = TempDir::new();
    fixture_v3(other.path());
    std::fs::copy(
        other.path().join(DB_FILE_NAME),
        dir.path().join(DB_FILE_NAME),
    )
    .unwrap();
    let copied = file_bytes(&dir.path().join(DB_FILE_NAME));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("different file"), "{e}");
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), copied);
    assert_no_values(Some(&e));
}

/// Going back to the previous version after an import, using it, then
/// starting this version again without emptying the schema: the schema holds
/// the first import, `server.db` has changed since. The server refuses to
/// start and names both ways out, never choosing one silently.
#[test]
fn a_changed_old_file_after_an_import_stops_the_start() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    assert!(matches!(
        run(&dir, None).unwrap(),
        Outcome::Imported { renamed: true, .. }
    ));
    // Going back (docs/install.md): the renamed file under its old name,
    // and the previous version changes a row.
    std::fs::rename(renamed_path(dir.path()), dir.path().join(DB_FILE_NAME)).unwrap();
    {
        let conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        conn.execute(
            // A plain value: the fixture holds 64-bit extremes, so `+ 1`
            // could overflow to REAL, which the STRICT table refuses.
            "UPDATE users SET updated_at = 1234567 WHERE id = 1",
            [],
        )
        .unwrap();
    }
    let changed = file_bytes(&dir.path().join(DB_FILE_NAME));
    let rows_before: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM users", (), |r| r.get(0))
            .unwrap()
    });

    let e = format!("{:#}", run(&dir, None).unwrap_err());
    for want in [
        "different file",
        "does not choose",
        "To keep the data in PostgreSQL: move server.db",
        "To use the file instead: empty the server's database schema",
        "Going Back",
    ] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert!(!e.contains("Nothing was changed"), "{e}");
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), changed);
    assert!(!renamed_path(dir.path()).exists());
    let rows_after: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM users", (), |r| r.get(0))
            .unwrap()
    });
    assert_eq!(rows_before, rows_after, "PostgreSQL was not changed");
    assert_lock_free(&dir);
    assert_no_values(Some(&e));

    // Moving the file away (the first way out) lets the server start.
    std::fs::rename(
        dir.path().join(DB_FILE_NAME),
        dir.path().join("server.db.kept"),
    )
    .unwrap();
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
}

/// Two servers starting at once on the same data directory and schema: one
/// imports, the other waits (saying so in the log) and finds it done. The
/// test holds the import lock until both are waiting, so neither can find
/// the file already renamed before it takes its turn.
#[test]
fn two_servers_starting_at_once_import_once() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let expected = expected_rows(dir.path());
    logs();
    let schema = dir.database().schema().unwrap().to_owned();
    let waiting = || log_lines_with(&schema, "waiting for it to finish");
    let before = waiting();
    let held = hold_import_lock(&dir);
    let options = ImportOptions {
        lock_wait_log: std::time::Duration::from_millis(300),
        ..ImportOptions::default()
    };
    let outcomes: Vec<Outcome> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..2)
            .map(|_| s.spawn(|| run_with(&dir, &options).unwrap()))
            .collect();
        // Both wait for the lock, and say so, while the test holds it.
        let started = std::time::Instant::now();
        while waiting() < before + 2 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "the servers did not wait"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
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
    assert_same(&expected, &dir, &[]);
    let records: i64 = dir.sql(|c| {
        c.query_row("SELECT count(*) FROM import_log", (), |r| r.get(0))
            .unwrap()
    });
    assert_eq!(records, 1);
}

/// A schema already in use (set up fresh) and an old file put there later:
/// the file is ignored with a warning, as before the import existed.
#[test]
fn a_schema_in_use_ignores_an_old_file() {
    let s = TestServer::new();
    latest_fixture(s.dir.path());
    let original = file_bytes(&s.dir.path().join(DB_FILE_NAME));
    let path = s.dir.path().join(DB_FILE_NAME).display().to_string();
    let before = log_lines_with(&path, "ignores it");
    assert_eq!(run(&s.dir, None).unwrap(), Outcome::Ignored);
    assert_eq!(file_bytes(&s.dir.path().join(DB_FILE_NAME)), original);
    assert_eq!(log_lines_with(&path, "ignores it"), before + 1);
}

// ---------------------------------------------------------------------------
// Refused files
// ---------------------------------------------------------------------------

/// Builds a fixture, lets `damage` change it, and expects the import to be
/// refused with an error containing `want`, nothing changed.
fn refused(damage: impl FnOnce(&Connection), want: &[&str]) {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), MIGRATIONS.len());
        fill_latest(&conn);
        damage(&conn);
    }
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    for w in want {
        assert!(e.contains(w), "{w:?} not in: {e}");
    }
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));
}

#[test]
fn text_with_nul_is_refused_with_its_row() {
    refused(
        |c| {
            c.execute(
                "UPDATE users SET name = ?1 WHERE id = 7",
                [format!("{MARK}\0hidden")],
            )
            .unwrap();
        },
        &["table users", "row 7", "column name", "NUL"],
    );
}

/// An id above 2^62 (here `i64::MAX`, after which no new row could be stored
/// in PostgreSQL), in a row or as SQLite's AUTOINCREMENT high-water mark:
/// refused with a plain message. 2^62 itself is imported (`fill_latest`).
#[test]
fn an_id_above_the_import_range_is_refused() {
    refused(
        |c| {
            c.execute("UPDATE sso_removed_identities SET id = ?1", [i64::MAX])
                .unwrap();
        },
        &["table sso_removed_identities", "2^62"],
    );
    refused(
        |c| {
            c.execute_batch(&format!(
                "UPDATE sqlite_sequence SET seq = {} WHERE name = 'audit_log';",
                i64::MAX
            ))
            .unwrap();
        },
        &["table audit_log", "high-water mark"],
    );
}

#[test]
fn text_that_is_not_utf8_is_refused_with_its_row() {
    refused(
        |c| {
            c.execute(
                "UPDATE users SET email = CAST(x'ff46697874757265' AS TEXT) WHERE id = 1",
                [],
            )
            .unwrap();
        },
        &["table users", "row 1", "column email", "UTF-8"],
    );
}

/// A value SQLite accepted (its CHECK removed by hand) that PostgreSQL's
/// constraint refuses: the row id and the constraint are named.
#[test]
fn a_value_postgresql_refuses_is_named_by_row_and_constraint() {
    // The edited schema is read by a new connection.
    let dir = TempDir::new();
    {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), MIGRATIONS.len());
        fill_latest(&conn);
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master
                SET sql = replace(sql, 'CHECK (role IN (''administrator'', ''user''))', '')
              WHERE name = 'users';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }
    {
        let conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        conn.execute(
            "UPDATE users SET role = ?1 WHERE id = 7",
            [format!("{MARK}-root")],
        )
        .unwrap();
    }
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("table users, row 7"), "{e}");
    assert!(e.contains("users_role_check") && e.contains("23514"), "{e}");
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));
}

/// A view in place of a table, an unexpected column (whose name is SQL), a
/// file newer than this server, a file that is not a database, a directory.
#[test]
fn hostile_or_damaged_files_are_refused() {
    refused(
        |c| {
            c.execute_batch(
                "ALTER TABLE mail_sync_choices RENAME TO mail_sync_choices_old;
                 CREATE VIEW mail_sync_choices AS SELECT * FROM mail_sync_choices_old;",
            )
            .unwrap();
        },
        &["holds a view (mail_sync_choices)"],
    );
    refused(
        |c| {
            c.execute_batch("ALTER TABLE users ADD COLUMN \"x\"\"; DROP TABLE users; --\" TEXT;")
                .unwrap();
        },
        &["table users", "expected columns", "1 unknown"],
    );
    refused(
        |c| {
            c.pragma_update(None, "user_version", 99).unwrap();
        },
        &["newer than this server"],
    );

    // Not a SQLite file at all.
    let dir = TempDir::new();
    std::fs::write(
        dir.path().join(DB_FILE_NAME),
        format!("{MARK} not a database"),
    )
    .unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(relations(&dir), 0);
    assert_no_values(Some(&e));

    // A directory in place of the file.
    let dir = TempDir::new();
    std::fs::create_dir(dir.path().join(DB_FILE_NAME)).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("not a regular file"), "{e}");
    assert_eq!(relations(&dir), 0);
}

#[test]
fn a_flag_other_than_0_or_1_is_refused_with_its_row() {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), MIGRATIONS.len());
        fill_latest(&conn);
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master
                SET sql = replace(sql, 'CHECK (disabled IN (0, 1))', '')
              WHERE name = 'users';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }
    {
        let conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        conn.execute("UPDATE users SET disabled = 2 WHERE id = 9000000", [])
            .unwrap();
    }
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(
        e.contains("table users, row 9000000") && e.contains("column disabled"),
        "{e}"
    );
    assert_untouched(&dir, &original);
}

// ---------------------------------------------------------------------------
// The server on imported data
// ---------------------------------------------------------------------------

/// Copies a running server's schema into an old-style `server.db` (the last
/// SQLite schema), as an old server would have kept the same data.
fn export_to_sqlite(from: &TempDir, to: &Path) {
    let rows: Vec<Rows> = from.sql(|c| TABLES.iter().map(|t| pg_rows(c, t)).collect());
    let mut conn = Connection::open(to.join(DB_FILE_NAME)).unwrap();
    legacy_sqlite::migrate(&mut conn).unwrap();
    let tx = conn.transaction().unwrap();
    for (table, rows) in TABLES.iter().zip(rows) {
        let cols: Vec<&str> = table
            .columns
            .iter()
            .map(|c| if c.from_rowid { "rowid" } else { c.name })
            .collect();
        let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "INSERT OR REPLACE INTO {} ({}) VALUES ({})",
            table.name,
            cols.join(", "),
            marks.join(", ")
        );
        for row in rows {
            let values: Vec<rusqlite::types::Value> = row
                .into_iter()
                .map(|v| match v {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Integer(i) => rusqlite::types::Value::Integer(i),
                    Value::Text(s) => rusqlite::types::Value::Text(s),
                    Value::Blob(b) => rusqlite::types::Value::Blob(b),
                    _ => panic!("unexpected value"),
                })
                .collect();
            tx.execute(&sql, rusqlite::params_from_iter(values))
                .unwrap();
        }
    }
    tx.commit().unwrap();
}

/// The whole path: a server with an administrator using two-step
/// verification, a person with a password and a stored session; its data as
/// an old `server.db` next to the same master key in a new data directory;
/// the new server imports it at start (no setup code), and the administrator
/// signs in with password and code, the person with their password, and the
/// old session still works. Nothing secret is logged.
#[tokio::test]
async fn the_server_starts_on_imported_data_and_people_sign_in() {
    logs();
    let old = TestServer::new();
    let mut admin = old.set_up().await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .post("/api/v1/account/two-step/setup", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = admin
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": totp(&key, NOW, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    old.add_user("person@example.com", USER_PASSWORD).await;
    let session = admin.cookies.clone();

    let dir = TempDir::new();
    export_to_sqlite(&old.dir, dir.path());
    std::fs::copy(
        old.dir.path().join(wemailit_server::crypto::KEY_FILE_NAME),
        dir.path().join(wemailit_server::crypto::KEY_FILE_NAME),
    )
    .unwrap();
    let expected = expected_rows(dir.path());

    // The old install's mail store is not part of this test: the
    // administrator states there is no old mail.db.
    let new = TestServer::builder()
        .dir(dir)
        .import(wemailit_server::import::StartOptions {
            without: Some(wemailit_server::import::OldFile::MailDb),
            ..Default::default()
        })
        .build();
    assert!(
        new.codes.lock().unwrap().is_empty(),
        "no setup code: setup was done"
    );
    assert_same(&expected, &new.dir, &[]);
    assert!(!new.dir.path().join(DB_FILE_NAME).exists());
    assert!(renamed_path(new.dir.path()).exists());

    // The old session still works.
    let mut c = new.client();
    c.cookies = session;
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Password, then the two-step code (the next time step: the one used to
    // enrol is remembered as used).
    let mut c: Client<'_> = new.client();
    let r = c
        .post(
            "/api/v1/auth/login",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = c
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, NOW, 0) }),
        )
        .await;
    assert_eq!(r.code(), "code_already_used", "{}", r.body);
    new.clock.advance(30);
    let r = c
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, NOW + 30, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut p = new.client();
    let r = p.login("person@example.com", USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = p.login("person@example.com", "Wrong-Password-Import").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);

    // The reminder: information first, a warning after 30 days.
    let renamed = renamed_path(new.dir.path()).display().to_string();
    let warned = log_lines_with(&renamed, "days ago and is still kept");
    remind(new.state.db(), new.dir.path(), NOW + REMINDER_DAYS * 86_400);
    assert_eq!(
        log_lines_with(&renamed, "days ago and is still kept"),
        warned + 1,
        "no reminder warning for this file"
    );
    let text = log_text();
    for secret in [ADMIN_PASSWORD, USER_PASSWORD, key.as_str()] {
        assert!(!text.contains(secret), "a secret was logged");
    }

    // A restart: the old file has its new name, so the import finds nothing
    // to do (`NoOldFile`, without connecting), and the start still reminds
    // where the renamed file is.
    let file = renamed_path(new.dir.path()).display().to_string();
    let mentions = || {
        log_text()
            .lines()
            .filter(|l| l.contains(&file) && l.contains("WeMailIt never deletes it"))
            .count()
    };
    let before = mentions();
    // The first server (and its mail store's one-engine lock) must be gone
    // before the restart opens the same mail schema.
    let dir = new.into_dir();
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
    let restarted = TestServer::builder().dir(dir).build();
    assert!(mentions() > before, "no reminder on the restart");
    assert!(renamed_path(restarted.dir.path()).exists());
    assert_no_values(None);
}

/// No old file: nothing happens (the normal start), without connecting. A
/// side file alone with an empty schema: nothing to import.
#[test]
fn without_an_old_file_nothing_happens() {
    let dir = TempDir::new();
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert_eq!(relations(&dir), 0);
    let mut f = std::fs::File::create(dir.path().join("unrelated.db")).unwrap();
    f.write_all(b"x").unwrap();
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
    std::fs::write(dir.path().join(format!("{DB_FILE_NAME}-wal")), b"wal").unwrap();
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert_eq!(relations(&dir), 0);
}

// ---------------------------------------------------------------------------
// Hostile files: nothing in the file runs, and nothing hangs the start
// ---------------------------------------------------------------------------

/// The time budget the hostile-file tests give SQLite.
const BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

/// Builds an old file at schema `version` (filled when it is the latest),
/// lets `damage` change it, and expects the import to be refused within the
/// budget plus a margin, with `want` in the error, nothing changed and the
/// import lock released.
fn refused_in_time(version: usize, damage: impl FnOnce(&Connection), want: &[&str]) -> String {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), version);
        if version == MIGRATIONS.len() {
            fill_latest(&conn);
        }
        damage(&conn);
    }
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let options = ImportOptions {
        limits: wemailit_server::import::Limits {
            sqlite_time: BUDGET,
            ..wemailit_server::import::Limits::default()
        },
        ..ImportOptions::default()
    };
    let started = std::time::Instant::now();
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    let took = started.elapsed();
    assert!(
        took < BUDGET + std::time::Duration::from_secs(30),
        "refused only after {took:?}: {e}"
    );
    for w in want {
        assert!(e.contains(w), "{w:?} not in: {e}");
    }
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_untouched(&dir, &original);
    assert_lock_free(&dir);
    assert!(!dir.path().join("import-tmp").exists());
    assert_no_values(Some(&e));
    e
}

/// The SQL of a statement that never ends.
const ENDLESS: &str =
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

/// `users` as a view whose query never ends (it is read by migration 8):
/// refused as a view before anything reads it.
#[test]
fn a_view_in_place_of_a_table_is_refused() {
    refused_in_time(
        7,
        |c| {
            c.execute_batch(&format!(
                "PRAGMA writable_schema = ON;
                 DELETE FROM sqlite_master WHERE type IN ('index', 'trigger') AND tbl_name = 'users';
                 UPDATE sqlite_master
                    SET type = 'view', rootpage = 0,
                        sql = 'CREATE VIEW users AS SELECT x AS id FROM ({})'
                  WHERE name = 'users';
                 PRAGMA writable_schema = OFF;",
                ENDLESS.replace('\'', "''")
            ))
            .unwrap();
        },
        &["holds a view (users)"],
    );
}

/// A trigger the old server never made, one whose body was changed to a
/// query that never ends, and such a trigger on a table the old migrations
/// update (schema 3: migration 4 updates `users`): all refused before any
/// migration runs.
#[test]
fn unknown_or_changed_triggers_are_refused() {
    refused_in_time(
        MIGRATIONS.len(),
        |c| {
            c.execute_batch(
                "CREATE TRIGGER extra AFTER INSERT ON audit_log BEGIN DELETE FROM sessions; END;",
            )
            .unwrap();
        },
        &["a trigger WeMailIt never made"],
    );
    refused_in_time(
        MIGRATIONS.len(),
        |c| {
            c.execute_batch(&format!(
                "DROP TRIGGER mail_secrets_user_disabled;
                 CREATE TRIGGER mail_secrets_user_disabled AFTER UPDATE OF disabled ON users
                 BEGIN {ENDLESS}; END;"
            ))
            .unwrap();
        },
        &["trigger mail_secrets_user_disabled", "differs"],
    );
    refused_in_time(
        3,
        |c| {
            c.execute_batch(&format!(
                "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
                 VALUES (2, 'u2', 'mbx@example.com', '', 'user', 2, 2);
                 CREATE TRIGGER \"{MARK} loop\" AFTER UPDATE ON users BEGIN {ENDLESS}; END;"
            ))
            .unwrap();
        },
        &["a trigger WeMailIt never made"],
    );
}

/// A virtual table (FTS5) in place of one of the old tables, with the
/// right column names: refused before its module ever runs.
#[test]
fn a_virtual_table_is_refused() {
    refused_in_time(
        MIGRATIONS.len(),
        |c| {
            c.execute_batch(
                "DROP TABLE mail_sync_choices;
                 CREATE VIRTUAL TABLE mail_sync_choices USING fts5(user_id, choice, updated_at);",
            )
            .unwrap();
        },
        &["virtual table (mail_sync_choices)"],
    );
}

/// A table whose CHECK makes every row slow (it passes the structure check:
/// a CHECK cannot hold a subquery, but it can be expensive), with enough
/// rows that checking and migrating it would take hours (schema 3:
/// migration 4 updates every person without a password): SQLite is
/// interrupted once the time budget is spent.
#[test]
fn an_endless_query_is_stopped_by_the_time_budget() {
    let dir = TempDir::new();
    {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), 3);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
             SELECT i, 'u' || i, i || '@example.com', '', 'user', 1, 1 FROM n;",
        )
        .unwrap();
        conn.execute_batch(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master
                SET sql = replace(sql, 'updated_at INTEGER NOT NULL',
                    'updated_at INTEGER NOT NULL CHECK (length(printf(''%.*c'', 3000000, ''x'')) > 0)')
              WHERE name = 'users';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    }
    let options = ImportOptions {
        limits: wemailit_server::import::Limits {
            sqlite_time: BUDGET,
            ..wemailit_server::import::Limits::default()
        },
        ..ImportOptions::default()
    };
    let started = std::time::Instant::now();
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    let took = started.elapsed();
    assert!(e.contains("the time allowed"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert!(
        took < BUDGET + std::time::Duration::from_secs(30),
        "stopped only after {took:?}"
    );
    assert!(took >= BUDGET, "stopped before the budget: {took:?}");
    assert_eq!(relations(&dir), 0);
    assert_lock_free(&dir);
}

/// SQLite's message for a failed constraint quotes the constraint's name
/// from the file; the import's error never does (only the class and code).
#[test]
fn sqlite_messages_from_the_file_are_not_shown() {
    let dir = TempDir::new();
    {
        // Schema 7, one provider and a person single sign-on created after
        // it, linked nowhere: migration 8 adds a history row for them.
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), 7);
        conn.execute_batch(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
             VALUES (4, 'u4', 'sso@example.com', 'S', 'user', 300, 2, 'single_sign_on');
             INSERT INTO sso_providers (id, public_id, slug, position, provider_type, button_name,
                                        issuer, client_id, scopes, email_claim, new_people,
                                        require_verified_email, created_at, updated_at)
             VALUES (3, 'p3', 'kc', 0, 'keycloak', 'KC', 'https://kc.example.com/', 'c', 'openid',
                     'email', 'automatic', 1, 200, 250);",
        )
        .unwrap();
        // The file's CHECK on that table, named with a value, refuses it.
        conn.execute_batch(&format!(
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_master
                SET sql = replace(sql, 'unlinked_at INTEGER,',
                    'unlinked_at INTEGER CONSTRAINT \"{MARK} name\" CHECK (unlinked_at IS NULL),')
              WHERE name = 'sso_link_history';
             PRAGMA writable_schema = OFF;"
        ))
        .unwrap();
    }
    // SQLite itself names the constraint (this is what must not show).
    {
        let copy = dir.path().join("probe.db");
        std::fs::copy(dir.path().join(DB_FILE_NAME), &copy).unwrap();
        let conn = Connection::open(&copy).unwrap();
        let raw = conn
            .execute(
                "INSERT INTO sso_link_history (user_id, provider_id, unlinked_at) VALUES (4, 'p3', 1)",
                [],
            )
            .unwrap_err()
            .to_string();
        assert!(raw.contains(MARK), "SQLite's own message: {raw}");
        drop(conn);
        std::fs::remove_file(&copy).unwrap();
    }
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("a constraint of the old database failed"), "{e}");
    assert!(e.contains("migration 8"), "{e}");
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));
}

/// A value larger than allowed is refused with its table, column and row
/// before any row is read (also one larger than SQLite's own limit on the
/// copy); a file larger than allowed is refused before it is copied.
#[test]
fn values_and_files_larger_than_allowed_are_refused() {
    let dir = TempDir::new();
    let rowid = {
        let conn = legacy_at(&dir.path().join(DB_FILE_NAME), MIGRATIONS.len());
        fill_latest(&conn);
        conn.execute(
            "INSERT INTO encrypted_secrets (name, key_id, algorithm, nonce, ciphertext, updated_at)
             VALUES ('big', 'k', 'a', x'00', zeroblob(2000000), 1)",
            [],
        )
        .unwrap();
        conn.last_insert_rowid()
    };
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    let options = ImportOptions {
        limits: wemailit_server::import::Limits {
            value_bytes: 600_000,
            ..wemailit_server::import::Limits::default()
        },
        ..ImportOptions::default()
    };
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    for want in [
        "table encrypted_secrets",
        &format!("row {rowid} (SQLite rowid)"),
        "column ciphertext",
        "2000000 bytes",
    ] {
        assert!(e.contains(want), "{want:?} not in: {e}");
    }
    assert_untouched(&dir, &original);
    assert_no_values(Some(&e));

    let options = ImportOptions {
        limits: wemailit_server::import::Limits {
            file_bytes: 100_000,
            ..wemailit_server::import::Limits::default()
        },
        ..ImportOptions::default()
    };
    let e = format!("{:#}", run_with(&dir, &options).unwrap_err());
    assert!(e.contains("more than the 100000 bytes"), "{e}");
    assert_untouched(&dir, &original);
    assert!(!dir.path().join("import-tmp").exists());
}

/// A file with a second name (a hard link) is refused: the other name could
/// be another program's database.
#[test]
fn a_hard_linked_old_file_is_refused() {
    let dir = TempDir::new();
    let other = dir.path().join("elsewhere.db");
    {
        let conn = legacy_at(&other, MIGRATIONS.len());
        fill_latest(&conn);
    }
    std::fs::hard_link(&other, dir.path().join(DB_FILE_NAME)).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("2 names (hard links)"), "{e}");
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(relations(&dir), 0);
}

/// A link at the old name is refused, also when it is swapped in after the
/// first look (the file is opened without following links).
#[cfg(unix)]
#[test]
fn a_linked_old_file_is_refused() {
    let dir = TempDir::new();
    let other = dir.path().join("elsewhere.db");
    {
        let conn = legacy_at(&other, MIGRATIONS.len());
        fill_latest(&conn);
    }
    std::os::unix::fs::symlink(&other, dir.path().join(DB_FILE_NAME)).unwrap();
    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("not a regular file"), "{e}");
    assert_eq!(relations(&dir), 0);
}

/// A scratch directory that holds other files is not used: each import
/// makes a directory of its own (so nobody else made it or can write in
/// it), warns about the other one and leaves its files alone.
#[test]
fn a_scratch_directory_with_other_files_is_not_used() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let scratch = dir.path().join("import-tmp");
    std::fs::create_dir(&scratch).unwrap();
    std::fs::write(scratch.join("someone-elses.txt"), b"x").unwrap();
    let shown = scratch.display().to_string();
    let before = log_lines_with(&shown, "holds files that are not the import's");
    assert!(matches!(
        run(&dir, None).unwrap(),
        Outcome::Imported { renamed: true, .. }
    ));
    assert!(log_lines_with(&shown, "holds files that are not the import's") > before);
    assert_eq!(
        std::fs::read(scratch.join("someone-elses.txt")).unwrap(),
        b"x"
    );
    let entries: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("import-tmp"))
        .collect();
    assert_eq!(entries, ["import-tmp"], "the run's own directory is gone");
}

/// Copies of an old file left in the scratch directory (a crash after the
/// commit, a removal that failed) go at the next start, whatever path the
/// start takes; when removing fails, every start warns. Only the scratch
/// directory is touched.
#[test]
fn left_over_scratch_copies_are_removed_at_every_start() {
    let leave = |dir: &Path| {
        let scratch = dir.join("import-tmp");
        std::fs::create_dir_all(&scratch).unwrap();
        for suffix in ["", "-journal", "-wal", "-shm"] {
            std::fs::write(scratch.join(format!("{DB_FILE_NAME}{suffix}")), b"copy").unwrap();
        }
    };
    // No old file at all.
    let dir = TempDir::new();
    leave(dir.path());
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert!(!dir.path().join("import-tmp").exists());

    // After an import whose rename is still to be done, and after it.
    latest_fixture(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    assert!(matches!(
        run(&dir, Some(Fault::StopAfterCommit)).unwrap(),
        Outcome::Imported { renamed: false, .. }
    ));
    leave(dir.path());
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert!(!dir.path().join("import-tmp").exists());
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
    leave(dir.path());
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert!(!dir.path().join("import-tmp").exists());
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);

    // A copy that cannot be removed: a warning at each start, then removed.
    leave(dir.path());
    let stuck = dir.path().join("import-tmp").join(DB_FILE_NAME);
    let shown = stuck.display().to_string();
    let warned = || log_lines_with(&shown, "Delete it by hand");
    let before = warned();
    {
        let _hold = hold_open(&stuck);
        assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
        assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
        assert_eq!(warned(), before + 2, "no warning at each start");
    }
    assert_eq!(run(&dir, None).unwrap(), Outcome::NoOldFile);
    assert!(!dir.path().join("import-tmp").exists());
}

/// While it lives, a file cannot be removed.
#[cfg(windows)]
struct Held(#[allow(dead_code)] std::fs::File);

/// Keeps `path` from being removed while the guard lives.
#[cfg(windows)]
fn hold_open(path: &Path) -> Held {
    use std::os::windows::fs::OpenOptionsExt as _;
    // No sharing: Windows refuses to delete a file open this way.
    Held(
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap(),
    )
}

/// Keeps `path` from being removed while the guard lives: its directory
/// without write permission.
#[cfg(unix)]
fn hold_open(path: &Path) -> common::read_only::ReadOnlyDir {
    common::read_only::ReadOnlyDir::new(path.parent().unwrap())
}

/// The rename never replaces a file: a different file at the new name is
/// left alone (`TargetTaken`); the same bytes there (a crash between the
/// two steps of the rename) only lose the old name.
#[test]
fn the_rename_never_replaces_a_file() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    assert!(matches!(
        run(&dir, Some(Fault::StopAfterCommit)).unwrap(),
        Outcome::Imported { renamed: false, .. }
    ));
    std::fs::write(renamed_path(dir.path()), b"someone else's file").unwrap();
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::TargetTaken)
    );
    assert_eq!(
        file_bytes(&renamed_path(dir.path())),
        b"someone else's file"
    );
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), original);

    // The first step of the rename done (a second name), not the second.
    std::fs::remove_file(renamed_path(dir.path())).unwrap();
    std::fs::hard_link(dir.path().join(DB_FILE_NAME), renamed_path(dir.path())).unwrap();
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Renamed)
    );
    assert!(!dir.path().join(DB_FILE_NAME).exists());
    assert_eq!(file_bytes(&renamed_path(dir.path())), original);
}

/// An import record whose names were changed in the database is never
/// joined to the data directory: nothing is moved, the start goes on.
#[test]
fn a_changed_import_record_moves_nothing() {
    let dir = TempDir::new();
    latest_fixture(dir.path());
    let original = file_bytes(&dir.path().join(DB_FILE_NAME));
    assert!(matches!(
        run(&dir, Some(Fault::StopAfterCommit)).unwrap(),
        Outcome::Imported { renamed: false, .. }
    ));
    dir.sql(|c| {
        c.execute("UPDATE import_log SET renamed_to = '../escaped.db'", ())
            .unwrap();
    });
    assert_eq!(
        run(&dir, None).unwrap(),
        Outcome::AlreadyImported(RenameOutcome::Failed)
    );
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), original);
    assert!(!dir.path().parent().unwrap().join("escaped.db").exists());
    assert!(log_text().contains("names files WeMailIt never uses"));
}

/// The old server's default journal mode: a crash in the middle of a
/// transaction leaves a hot rollback journal next to a main file that
/// already holds part of the change. The copy is rolled back by SQLite, so
/// the half-done change does not arrive, and the journal is renamed with the
/// file (going back needs it).
#[test]
fn a_hot_rollback_journal_is_rolled_back_on_the_copy() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let staged = staging.join(DB_FILE_NAME);
    let conn = legacy_at(&staged, MIGRATIONS.len());
    fill_latest(&conn);
    conn.execute_batch("PRAGMA cache_size = 10;").unwrap();
    let committed: i64 = conn
        .query_row("SELECT count(*) FROM audit_log", [], |r| r.get(0))
        .unwrap();
    // A large transaction: SQLite must write changed pages into the main
    // file before the commit (its cache is small), keeping the originals in
    // the journal.
    conn.execute_batch(
        "BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO audit_log (at, actor, action, details)
         SELECT i, 'half-done', 'x', printf('%.300c', 'y') FROM n;",
    )
    .unwrap();
    // The files as a crash at this moment leaves them.
    for suffix in ["", "-journal"] {
        std::fs::copy(
            staging.join(format!("{DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    conn.execute_batch("ROLLBACK;").unwrap();
    drop(conn);
    let main = file_bytes(&dir.path().join(DB_FILE_NAME));
    let journal = file_bytes(&dir.path().join(format!("{DB_FILE_NAME}-journal")));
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
    let rows: i64 = dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM audit_log WHERE actor <> 'server update'",
            (),
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(rows, committed, "the half-done change did not arrive");
    assert_same(&expected, &dir, &[]);
    let new = renamed_path(dir.path());
    assert_eq!(file_bytes(&new), main, "the main file is unchanged");
    assert_eq!(
        file_bytes(&PathBuf::from(format!("{}-journal", new.display()))),
        journal,
        "the journal moved with it, unchanged"
    );
    assert!(!dir.path().join(format!("{DB_FILE_NAME}-journal")).exists());
    assert_no_values(None);
}

/// What the bundled SQLite (3.54) itself does with a hot rollback journal
/// whose trailer names a super-journal by an absolute path outside the
/// database's directory, opened with the import's own settings
/// (`open_copy`): the first read plays the journal back and then deletes the
/// named file only when its name has the shape SQLite gives super-journals
/// (`…-mjXXXXXX9XX`) and the file lists this database's journal, as a real
/// super-journal does; any other file is left alone. So with this SQLite a
/// crafted journal cannot delete an arbitrary file; the import refuses
/// every journal naming a super-journal anyway, before SQLite sees it
/// (WeMailIt never wrote one, and an older or other SQLite may be laxer).
#[test]
fn sqlite_deletes_the_file_a_hot_journal_names() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    let elsewhere = dir.path().join("elsewhere");
    for d in [&staging, &elsewhere] {
        std::fs::create_dir(d).unwrap();
    }
    for (i, (name, lists_journal, deleted)) in [
        ("secret.key", false, false),
        ("secret-mj0123459AB", false, false),
        ("secret-mj0123459AC", true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let copy = dir.path().join(format!("copy-{i}"));
        std::fs::create_dir(&copy).unwrap();
        common::hot_pair(&staging, &copy, "x.db");
        for f in ["x.db", "x.db-journal"] {
            std::fs::remove_file(staging.join(f)).ok();
        }
        let marker = elsewhere.join(name);
        let mut content = b"a key\0".to_vec();
        if lists_journal {
            content.extend_from_slice(copy.join("x.db-journal").to_str().unwrap().as_bytes());
            content.push(0);
        }
        std::fs::write(&marker, &content).unwrap();
        common::name_super_journal(&copy.join("x.db-journal"), &marker);
        let size = std::fs::metadata(copy.join("x.db")).unwrap().len();
        let (conn, _budget) = wemailit_server::import::open_copy(
            &copy.join("x.db"),
            &wemailit_server::import::Limits::default(),
        )
        .unwrap();
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        assert!(
            std::fs::metadata(copy.join("x.db")).unwrap().len() < size,
            "the hot journal was played back (the file cut to its old size)"
        );
        assert_eq!(!marker.exists(), deleted, "{name}");
    }
}

/// A `server.db-journal` naming another file (a super-journal) is refused
/// before SQLite opens the copy: the named file, the old files and the
/// schema stay as they were.
#[test]
fn a_journal_naming_another_file_is_refused() {
    let dir = TempDir::new();
    let staging = dir.path().join("staging");
    std::fs::create_dir(&staging).unwrap();
    let staged = staging.join(DB_FILE_NAME);
    let conn = legacy_at(&staged, MIGRATIONS.len());
    fill_latest(&conn);
    conn.execute_batch(
        "PRAGMA cache_size = 10;
         BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
         INSERT INTO audit_log (at, actor, action, details)
         SELECT i, 'half-done', 'x', printf('%.300c', 'y') FROM n;",
    )
    .unwrap();
    for suffix in ["", "-journal"] {
        std::fs::copy(
            staging.join(format!("{DB_FILE_NAME}{suffix}")),
            dir.path().join(format!("{DB_FILE_NAME}{suffix}")),
        )
        .unwrap();
    }
    conn.execute_batch("ROLLBACK;").unwrap();
    drop(conn);
    std::fs::remove_dir_all(&staging).unwrap();
    let elsewhere = std::env::temp_dir().join(format!("wemailit-marker-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let marker = elsewhere.join("server-mj0123459AB");
    std::fs::write(&marker, b"a key").unwrap();
    let journal_path = dir.path().join(format!("{DB_FILE_NAME}-journal"));
    common::name_super_journal(&journal_path, &marker);
    let main = file_bytes(&dir.path().join(DB_FILE_NAME));
    let journal = file_bytes(&journal_path);

    let e = format!("{:#}", run(&dir, None).unwrap_err());
    assert!(e.contains("super-journal"), "{e}");
    assert!(marker.exists(), "the named file is still there");
    assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)), main);
    assert_eq!(file_bytes(&journal_path), journal);
    assert!(!renamed_path(dir.path()).exists());
    assert_eq!(relations(&dir), 0, "nothing in PostgreSQL");
    assert_no_values(Some(&e));
    std::fs::remove_dir_all(&elsewhere).unwrap();
}

/// Every old schema version, 0 (a file the old server made but never set
/// up: zero bytes) to the last, is migrated and imported; version 1 shows
/// migration 2's change (a recovery session gets the method `recovery`).
#[test]
fn every_old_schema_version_is_imported() {
    for version in 0..=MIGRATIONS.len() {
        let dir = TempDir::new();
        {
            let conn = legacy_at(&dir.path().join(DB_FILE_NAME), version);
            if version >= 1 {
                conn.execute_batch(
                    "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
                     VALUES (1, 'u1', 'ada@example.com', 'Ada', 'administrator', 1, 1);
                     INSERT INTO password_credentials (user_id, phc, changed_at)
                     VALUES (1, 'phc', 1);
                     INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at,
                                           idle_timeout, expires_at)
                     VALUES (x'01', 1, 'recovery', 1, 1, 60, 9999999999);",
                )
                .unwrap();
            }
            if version >= 5 {
                // The server gave every session an id from schema 5 on.
                conn.execute_batch("UPDATE sessions SET public_id = 's1';")
                    .unwrap();
            }
        }
        if version == 0 {
            assert_eq!(file_bytes(&dir.path().join(DB_FILE_NAME)).len(), 0);
        }
        let Outcome::Imported { record, renamed } = run(&dir, None).unwrap() else {
            panic!("version {version} not imported");
        };
        assert!(renamed, "version {version}");
        assert_eq!(record.legacy_version, i64::try_from(version).unwrap());
        let (users, sessions): (i64, i64) = dir.sql(|c| {
            c.query_row(
                "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM sessions)",
                (),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        });
        let want = i64::from(version >= 1);
        assert_eq!((users, sessions), (want, want), "version {version}");
        // The later server migrations ran after the import, the last one
        // (Link Mailbox's `mail_account_links`) included.
        let (reached, links): (i64, i64) = dir.sql(|c| {
            c.query_row(
                "SELECT (SELECT MAX(version)::bigint FROM schema_version),
                        (SELECT count(*) FROM mail_account_links)",
                (),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        });
        assert_eq!(
            reached,
            i64::try_from(wemailit_server::store_pg_schema::PG_MIGRATIONS.len()).unwrap(),
            "version {version}"
        );
        assert_eq!(links, 0, "version {version}");
        if version >= 1 {
            let method: String = dir.sql(|c| {
                c.query_row("SELECT method FROM sessions", (), |r| r.get(0))
                    .unwrap()
            });
            let want = if version == 1 {
                "recovery"
            } else {
                "local_accounts"
            };
            assert_eq!(method, want, "version {version}");
        }
    }
}

/// A server setting up a schema that is not in use yet waits while another
/// server imports into it, then finds the imported data (it never makes an
/// empty schema next to an old file being imported).
#[test]
fn setting_up_a_fresh_schema_waits_for_an_import() {
    let dir = TempDir::new();
    logs();
    let held = hold_import_lock(&dir);
    std::thread::scope(|s| {
        let opening = s.spawn(|| store::Db::open(&dir.database()).map(|_| ()));
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert!(
            !opening.is_finished(),
            "the schema was set up during an import"
        );
        assert_eq!(relations(&dir), 0);
        unlock(&held, &dir);
        opening.join().unwrap().unwrap();
    });
    assert!(relations(&dir) > 0);
    assert_lock_free(&dir);
}
