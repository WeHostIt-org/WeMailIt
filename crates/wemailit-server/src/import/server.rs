//! Importing an old `<data dir>/server.db` into the server's PostgreSQL
//! schema, at start, before anything else uses the schema.
//!
//! When `server.db` is there and the schema has no server data yet:
//!
//! 1. one importer at a time per schema (a session advisory lock, held until
//!    the rename is done; a second server starting at once waits, then finds
//!    the import done);
//! 2. the file and its `-journal` / `-wal` are copied byte for byte into
//!    `<data dir>/import-tmp` (the original is only read, never opened by
//!    SQLite); the copy is brought to the last SQLite version with
//!    [`legacy_sqlite::migrate`] and checked ([`super::check_source`]);
//! 3. one PostgreSQL transaction, under the migrations' lock: the baseline's
//!    tables, every row of every table in [`TABLES`] (ids kept, `rowid` into
//!    `seq`), the identity sequences moved past the loaded ids, the
//!    baseline's indexes and triggers (created after the load, so they cannot
//!    fire during it), a check of every table (row count and a digest of
//!    every value, read back), any later migrations, the schema version and
//!    the `import_log` row; then the commit;
//! 4. only then the old file and its side files are renamed to
//!    `server.db.imported-<UTC time>` in the same directory (never deleted).
//!
//! Any failure before the commit leaves the schema empty and the file
//! untouched, and the server refuses to start (it must not start empty and
//! offer First Time Setup next to the real data). A crash after the commit
//! leaves the `import_log` row: the next start finishes the rename and never
//! imports again. A schema already in use without an `import_log` row keeps
//! the earlier behaviour: the file is ignored with a warning.

use std::path::Path;

use anyhow::{Context, Result};
use wemailit_sql::{params, Conn, PgConfig};

use super::{
    check_source, copy_file_set, copy_table, ensure_import_log, finish_renames, import_record,
    imported_name, open_copy, record_import, regular_file_at, reset_sequences, verify_table,
    Column as C, ImportRecord, RenameOutcome, Scratch, Table, SIDE_SUFFIXES,
};
use crate::legacy_sqlite::{self, DB_FILE_NAME};
use crate::store::{self, Db};
use crate::store_pg_schema::{BASELINE_INDEXES, BASELINE_TABLES, PG_MIGRATIONS};

/// Days after an import from which the start-up log warns that the renamed
/// old file is still there.
pub const REMINDER_DAYS: i64 = 30;

/// Every table of the old server database, parents before children (every
/// foreign key points at `users`), with its columns in PostgreSQL's order as
/// the baseline ([`BASELINE_TABLES`]) makes them. Frozen like the SQLite
/// schema: a later migration that changes a table runs after the load and
/// does not change this list (`tests/import.rs` compares it with both).
pub const TABLES: &[Table] = &[
    Table {
        name: "setup_state",
        columns: &[
            C::int("id"),
            C::blob("code_hash"),
            C::int("code_failures"),
            C::int("code_created_at"),
            C::int("completed_at"),
        ],
        key: &["id"],
        identity: &[],
        autoincrement: false,
        replaces_on: Some("id"),
    },
    Table {
        name: "setup_sessions",
        columns: &[
            C::blob("token_hash"),
            C::int("created_at"),
            C::int("expires_at"),
        ],
        key: &["token_hash"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "users",
        columns: &[
            C::int("id"),
            C::text("public_id"),
            C::text("email"),
            C::text("name"),
            C::text("role"),
            C::flag("disabled"),
            C::flag("two_step_setup_required"),
            C::int("created_at"),
            C::int("updated_at"),
            C::text("origin"),
            C::int("two_step_reset_at"),
            C::text("two_step_reset_by"),
            C::flag("provisional"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "password_credentials",
        columns: &[C::int("user_id"), C::text("phc"), C::int("changed_at")],
        key: &["user_id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sessions",
        columns: &[
            C::blob("token_hash"),
            C::int("user_id"),
            C::text("kind"),
            C::int("created_at"),
            C::int("last_seen_at"),
            C::int("idle_timeout"),
            C::int("expires_at"),
            C::text("client_ip"),
            C::text("method"),
            C::text("verified_endpoint"),
            C::text("second_step"),
            C::text("public_id"),
            C::text("label"),
            C::int("confirmed_until"),
            C::rowid("seq"),
        ],
        key: &["token_hash"],
        identity: &["seq"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "server_settings",
        columns: &[C::int("id"), C::text("settings"), C::int("updated_at")],
        key: &["id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "mail_server",
        columns: &[
            C::int("id"),
            C::text("kind"),
            C::text("mailcow_host"),
            C::text("imap"),
            C::text("smtp"),
            C::text("sieve_host"),
            C::text("dav_url"),
            C::int("updated_at"),
            C::flag("private_network"),
        ],
        key: &["id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sign_in_methods",
        columns: &[C::text("method"), C::text("settings"), C::int("updated_at")],
        key: &["method"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sso_providers",
        columns: &[
            C::int("id"),
            C::text("public_id"),
            C::text("slug"),
            C::int("position"),
            C::text("provider_type"),
            C::text("button_name"),
            C::text("issuer"),
            C::text("client_id"),
            C::text("scopes"),
            C::text("email_claim"),
            C::text("admin_group"),
            C::text("new_people"),
            C::flag("require_verified_email"),
            C::int("created_at"),
            C::int("updated_at"),
            C::flag("private_network"),
            C::int("issuer_changed_at"),
            C::int("client_id_changed_at"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "encrypted_secrets",
        columns: &[
            C::text("name"),
            C::text("key_id"),
            C::text("algorithm"),
            C::blob("nonce"),
            C::blob("ciphertext"),
            C::int("updated_at"),
        ],
        key: &["name"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "audit_log",
        columns: &[
            C::int("id"),
            C::int("at"),
            C::int("actor_user_id"),
            C::text("actor"),
            C::text("action"),
            C::text("client_ip"),
            C::text("details"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: true,
        replaces_on: None,
    },
    Table {
        name: "mail_secrets",
        columns: &[
            C::text("owner"),
            C::int("user_id"),
            C::int("account"),
            C::text("kind"),
            C::text("key_id"),
            C::text("algorithm"),
            C::blob("nonce"),
            C::blob("ciphertext"),
            C::int("updated_at"),
            C::text("verified_endpoint"),
            C::int("version"),
        ],
        key: &["owner", "account", "kind"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "pending_sign_ins",
        columns: &[
            C::blob("token_hash"),
            C::int("user_id"),
            C::text("kind"),
            C::text("method"),
            C::text("verified_endpoint"),
            C::text("stage"),
            C::text("second_step"),
            C::text("required_for"),
            C::text("codes_reason"),
            C::text("client_ip"),
            C::text("label"),
            C::int("created_at"),
            C::int("expires_at"),
            C::int("relink_allowance_id"),
            C::text("relink_provider_id"),
            C::text("relink_issuer"),
            C::text("relink_client_id"),
            C::text("relink_subject"),
            C::text("relink_email"),
            C::rowid("seq"),
        ],
        key: &["token_hash"],
        identity: &["seq"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "two_step_credentials",
        columns: &[
            C::int("user_id"),
            C::text("key_id"),
            C::text("algorithm"),
            C::blob("nonce"),
            C::blob("ciphertext"),
            C::int("last_step"),
            C::int("created_at"),
            C::int("last_used_at"),
        ],
        key: &["user_id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "two_step_pending_secrets",
        columns: &[
            C::int("user_id"),
            C::blob("owner_hash"),
            C::text("key_id"),
            C::text("algorithm"),
            C::blob("nonce"),
            C::blob("ciphertext"),
            C::int("created_at"),
            C::int("expires_at"),
        ],
        key: &["user_id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "recovery_codes",
        columns: &[
            C::int("user_id"),
            C::blob("code_hash"),
            C::int("created_at"),
        ],
        key: &["user_id", "code_hash"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "trusted_browsers",
        columns: &[
            C::blob("token_hash"),
            C::text("public_id"),
            C::int("user_id"),
            C::text("label"),
            C::text("client_ip"),
            C::int("created_at"),
            C::int("expires_at"),
            C::int("last_used_at"),
            C::rowid("seq"),
        ],
        key: &["token_hash"],
        identity: &["seq"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "two_step_settings",
        columns: &[
            C::int("id"),
            C::flag("ask_after_mailbox_login"),
            C::flag("ask_after_single_sign_on"),
            C::flag("allow_trusted_browsers"),
            C::int("updated_at"),
        ],
        key: &["id"],
        identity: &[],
        autoincrement: false,
        replaces_on: Some("id"),
    },
    Table {
        name: "sso_identities",
        columns: &[
            C::int("id"),
            C::int("user_id"),
            C::text("provider_id"),
            C::text("issuer"),
            C::text("client_id"),
            C::text("subject"),
            C::int("created_at"),
            C::int("last_used_at"),
            C::flag("relinked"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sso_relink_allowances",
        columns: &[
            C::int("id"),
            C::int("user_id"),
            C::text("provider_id"),
            C::text("issuer"),
            C::text("client_id"),
            C::text("created_by"),
            C::int("created_by_user_id"),
            C::int("created_at"),
            C::int("expires_at"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sso_link_history",
        columns: &[
            C::int("user_id"),
            C::text("provider_id"),
            C::int("last_sign_in_at"),
            C::int("unlinked_at"),
            C::int("relink_cancelled_at"),
            C::text("relink_cancelled_by"),
        ],
        key: &["user_id", "provider_id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sso_invitations",
        columns: &[
            C::int("id"),
            C::text("public_id"),
            C::text("provider_id"),
            C::text("issuer"),
            C::text("client_id"),
            C::text("email"),
            C::text("name"),
            C::text("created_by"),
            C::int("created_by_user_id"),
            C::int("created_at"),
            C::int("expires_at"),
            C::int("claimed_by"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "sso_removed_identities",
        columns: &[
            C::int("id"),
            C::int("user_id"),
            C::text("provider_id"),
            C::text("issuer"),
            C::text("client_id"),
            C::text("subject"),
            C::int("removed_at"),
        ],
        key: &["id"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: None,
    },
    Table {
        name: "mail_sync_choices",
        columns: &[C::int("user_id"), C::text("choice"), C::int("updated_at")],
        key: &["user_id"],
        identity: &[],
        autoincrement: false,
        replaces_on: None,
    },
];

/// Test builds only: where [`import_at_start`] stops on purpose, to show what
/// a crash at that point leaves behind.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Fail inside the transaction, right after copying this table.
    FailAfterTable(&'static str),
    /// Fail inside the transaction, just before the commit (everything copied
    /// and checked).
    FailBeforeCommit,
    /// Return right after the commit, before any rename.
    StopAfterCommit,
}

/// Options of [`import_at_start`].
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Tests only: stop at this point (see [`Fault`]).
    #[doc(hidden)]
    pub fault: Option<Fault>,
}

/// What [`import_at_start`] found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// No old file (and nothing left to rename).
    NoOldFile,
    /// The old file was imported now.
    Imported {
        /// The record written with the rows.
        record: ImportRecord,
        /// Whether the old file has its new name now (false: the next start
        /// renames it).
        renamed: bool,
    },
    /// The old file was imported before; the rename was finished or checked.
    AlreadyImported(RenameOutcome),
    /// The schema was in use without an import: the old file is ignored.
    Ignored,
}

/// The import at start (see the module documentation). `now` (Unix seconds)
/// stamps the record and the new file name. Connects on a plain thread of
/// its own, so it may be called from anywhere.
///
/// # Errors
///
/// When an old file is there and cannot be imported: the message says what
/// to do, and nothing was changed (the schema is still empty, the file still
/// has its name). Also database and file errors.
pub fn import_at_start(
    data_dir: &Path,
    database: &PgConfig,
    now: i64,
    options: &ImportOptions,
) -> Result<Outcome> {
    let schema = database
        .schema()
        .context("no database schema configured for the server")?
        .to_owned();
    store::check_schema_name(&schema)?;
    let path = data_dir.join(DB_FILE_NAME);
    // Fails closed: a path that cannot be checked may hide the file.
    let present = regular_file_at(&path)?;
    let mut sides = false;
    for suffix in SIDE_SUFFIXES {
        sides |= regular_file_at(&data_dir.join(format!("{DB_FILE_NAME}{suffix}")))?;
    }
    if !present && !sides {
        return Ok(Outcome::NoOldFile);
    }
    store::off_runtime(|| {
        let config = database
            .clone()
            .with_lock_timeout(Some(wemailit_sql::DEFAULT_LOCK_TIMEOUT))
            .with_idle_in_transaction_timeout(Some(store::IDLE_IN_TRANSACTION_TIMEOUT));
        let conn = Conn::connect(&config).context("cannot connect to the server database")?;
        // One importer per schema until its rename is done: held by this
        // session, released when the connection closes (also on a crash).
        let key = wemailit_sql::lock_key(&format!("wemailit.server.import/{schema}"));
        conn.query_row(
            "SELECT 1 FROM (SELECT pg_advisory_lock(?1)) AS locked",
            params![key],
            |r| r.get::<i64>(0),
        )
        .context("cannot take the import lock of the server database")?;
        let in_use = store::has_version_table(&conn, &schema)? && store::schema_version(&conn)? > 0;
        if in_use {
            return Ok(match import_record(&conn, DB_FILE_NAME)? {
                Some(record) => Outcome::AlreadyImported(rename(data_dir, &record)),
                None => {
                    if present {
                        warn_ignored(&path);
                        Outcome::Ignored
                    } else {
                        Outcome::NoOldFile
                    }
                }
            });
        }
        if !present {
            return Ok(Outcome::NoOldFile);
        }
        import(&conn, data_dir, &schema, now, options).with_context(|| {
            format!(
                "cannot import the old server database {} into PostgreSQL (schema \"{schema}\"). \
                 Nothing was changed: the old file is untouched and the schema is still empty. \
                 The server does not start without its data (it would offer First Time Setup \
                 next to it); fix the cause below and start again, or keep running the previous \
                 version (see docs/install.md, Upgrading To PostgreSQL)",
                path.display()
            )
        })
    })
}

fn warn_ignored(path: &Path) {
    tracing::warn!(
        file = %path.display(),
        "an old server database file is in the data directory, but the PostgreSQL schema \
         already holds the server's data (not imported from this file); this server ignores \
         it. It still holds password hashes, sealed mail passwords and authenticator secrets: \
         keep it where only the server's administrators can read it"
    );
}

/// Finishes (or checks) the rename after an import, logging what happened;
/// a failure is logged and retried at the next start.
fn rename(data_dir: &Path, record: &ImportRecord) -> RenameOutcome {
    let new = data_dir.join(&record.renamed_to);
    match finish_renames(data_dir, record) {
        Ok(RenameOutcome::Renamed) => {
            tracing::info!(
                file = %new.display(),
                "the imported old server database now has its new name; WeMailIt never \
                 deletes it (see docs/install.md, Upgrading To PostgreSQL)"
            );
            RenameOutcome::Renamed
        }
        Ok(RenameOutcome::DifferentFile) => {
            warn_ignored(&data_dir.join(DB_FILE_NAME));
            RenameOutcome::DifferentFile
        }
        Ok(RenameOutcome::TargetTaken) => {
            tracing::warn!(
                file = %new.display(),
                "the imported old server database is still under its old name, and its new \
                 name is taken; this server ignores it. Move one of them away"
            );
            RenameOutcome::TargetTaken
        }
        Ok(other) => other,
        Err(e) => {
            tracing::warn!(
                "the old server database was imported, but renaming it failed ({e:#}); the \
                 server ignores it and tries again at the next start"
            );
            RenameOutcome::Failed
        }
    }
}

/// The import itself, holding the import lock.
fn import(
    conn: &Conn,
    data_dir: &Path,
    schema: &str,
    now: i64,
    options: &ImportOptions,
) -> Result<Outcome> {
    let path = data_dir.join(DB_FILE_NAME);
    anyhow::ensure!(
        PG_MIGRATIONS.first().copied() == Some(&[BASELINE_TABLES, BASELINE_INDEXES][..]),
        "the first PostgreSQL migration is not the baseline"
    );
    tracing::info!(
        file = %path.display(),
        schema,
        "importing the old server database into PostgreSQL; the server starts when this is done"
    );
    let mut scratch = Scratch::create(data_dir, DB_FILE_NAME)?;
    let copied = copy_file_set(data_dir, DB_FILE_NAME, &mut scratch)?;
    let renamed_to = imported_name(DB_FILE_NAME, now);
    let record = {
        let mut src = open_copy(&copied.path)?;
        let legacy_version = legacy_sqlite::user_version(&src)?;
        legacy_sqlite::migrate(&mut src)
            .context("cannot bring the old database to the last SQLite version")?;
        let unknown = check_source(&src, TABLES)?;
        if unknown > 0 {
            tracing::warn!(
                unknown,
                "the old server database holds tables WeMailIt does not know; they are not \
                 imported (the renamed old file keeps them)"
            );
        }

        let tx = conn.write_immediate(store::migrate_lock_key(schema)?)?;
        store::prepare_schema(&tx, schema)?;
        if store::schema_version(&tx)? > 0 {
            // Another server set the schema up meanwhile (not through this lock).
            drop(tx);
            warn_ignored(&path);
            return Ok(Outcome::Ignored);
        }
        let counts = copy_baseline(&src, &tx, options)?;
        let known = store::known_version()?;
        for (i, parts) in PG_MIGRATIONS.iter().enumerate().skip(1) {
            for part in *parts {
                tx.batch(part)
                    .with_context(|| format!("server database migration {} failed", i + 1))?;
            }
        }
        for version in 1..=known {
            tx.execute(
                "INSERT INTO schema_version (version, applied_at) VALUES (?1, ?2)",
                params![version, now],
            )?;
        }
        let record = ImportRecord {
            source: DB_FILE_NAME.to_owned(),
            source_bytes: copied.bytes,
            source_sha256: copied.sha256.clone(),
            legacy_version,
            tables: serde_json::Value::Object(counts).to_string(),
            renamed_to,
            finished_at: now,
        };
        ensure_import_log(&tx)?;
        record_import(&tx, &record)?;
        if options.fault == Some(Fault::FailBeforeCommit) {
            anyhow::bail!("test fault before the commit");
        }
        tx.commit().context("cannot commit the import")?;
        record
    };
    if let Err(e) = scratch.clean() {
        tracing::warn!("{e:#}");
    }
    let rows: u64 = record_rows(&record);
    tracing::info!(
        schema,
        rows,
        "imported the old server database into PostgreSQL and checked every row"
    );
    if options.fault == Some(Fault::StopAfterCommit) {
        return Ok(Outcome::Imported {
            record,
            renamed: false,
        });
    }
    let renamed = rename(data_dir, &record) == RenameOutcome::Renamed;
    Ok(Outcome::Imported { record, renamed })
}

/// Creates the baseline tables, copies every table of the old database into
/// them, resets the sequences, creates the indexes and triggers, and checks
/// every copied row. Returns the row count of each table, by name.
fn copy_baseline(
    src: &wemailit_sql::rusqlite::Connection,
    tx: &wemailit_sql::Tx<'_>,
    options: &ImportOptions,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    tx.batch(BASELINE_TABLES)
        .context("cannot create the server's tables")?;
    let mut copies = Vec::with_capacity(TABLES.len());
    let mut counts = serde_json::Map::new();
    for table in TABLES {
        let copy = copy_table(src, tx, table)?;
        tracing::info!(
            table = table.name,
            rows = copy.rows,
            bytes = copy.bytes,
            "imported a table of the old server database"
        );
        counts.insert(table.name.to_owned(), copy.rows.into());
        copies.push(copy);
        if options.fault == Some(Fault::FailAfterTable(table.name)) {
            anyhow::bail!("test fault after table {}", table.name);
        }
    }
    for table in TABLES {
        reset_sequences(src, tx, table)?;
    }
    tx.batch(BASELINE_INDEXES)
        .context("cannot create the server's indexes and triggers")?;
    for (table, copy) in TABLES.iter().zip(&copies) {
        verify_table(tx, table, copy)?;
    }
    Ok(counts)
}

fn record_rows(record: &ImportRecord) -> u64 {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&record.tables)
        .map_or(0, |m| {
            m.values().filter_map(serde_json::Value::as_u64).sum()
        })
}

/// The start-up reminder: when the server's schema holds an import of
/// `server.db` and the renamed file is still in the data directory, logs
/// where it is (a warning from [`REMINDER_DAYS`] after the import on). Never
/// deletes anything; a failure is only logged.
pub fn remind(db: &Db, data_dir: &Path, now: i64) {
    let record = match db.call_sync(|c| import_record(c, DB_FILE_NAME)) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("cannot read the record of the old server database's import: {e:#}");
            return;
        }
    };
    let file = data_dir.join(&record.renamed_to);
    if !matches!(regular_file_at(&file), Ok(true)) {
        return;
    }
    let days = (now - record.finished_at).max(0) / 86_400;
    if days >= REMINDER_DAYS {
        tracing::warn!(
            file = %file.display(),
            days,
            "the old server database was imported into PostgreSQL {days} days ago and is still \
             kept in the data directory. WeMailIt never deletes it. It holds password hashes, \
             sealed mail passwords and authenticator secrets: once you no longer need to go \
             back, delete it (with its -journal, -wal or -shm files, if any), or move it where \
             only administrators can read it"
        );
    } else {
        tracing::info!(
            file = %file.display(),
            days,
            "the old server database (imported into PostgreSQL) is kept in the data directory; \
             WeMailIt never deletes it"
        );
    }
}
