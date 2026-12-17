//! Importing the engine's old SQLite mail store, `<data dir>/mail.db`, into
//! the mail store's PostgreSQL schema (`mail` unless configured otherwise),
//! at start, after the server's own data is open and before the engine
//! opens the schema.
//!
//! When `mail.db` is there and the mail schema holds no mail store yet:
//!
//! 1. one importer at a time per schema (a session advisory lock, held until
//!    the rename is done; a second server starting at once waits, logging
//!    every 30 s, then finds the import done);
//! 2. the file and its `-journal` / `-wal` are copied byte for byte into
//!    `<data dir>/import-tmp-mail-<schema>-<random>` (the original is only read, never opened
//!    by SQLite); before anything in the copy runs, its schema is compared
//!    with what the engine's own migrations made at its version (the search
//!    index's FTS5 table and view are accepted only exactly as the engine
//!    made them, and never read), each table is quick-checked, the copy is
//!    brought to the last SQLite version with the engine's migrations
//!    (without the search index: [`mail_import::import_sqlite_migrations`]),
//!    and each address book's and calendar's item totals are counted again
//!    from its items (what PostgreSQL's triggers keep);
//! 3. one PostgreSQL transaction, under the engine's migration lock: the
//!    baseline's tables and the later migrations (the copy's rows already
//!    have the last version's shape), every row of every table in
//!    [`mail_import::TABLES`] (ids kept, `rowid` into `seq`, text changed
//!    exactly as the PostgreSQL store writes it: U+0000, `\u0000` in JSON,
//!    keys cut to what an index takes), the identity sequences moved past
//!    the loaded ids, the search document of every message written as the
//!    store writes it, the baseline's indexes and triggers (after the load),
//!    a check of every table (row count and a digest of every value, read
//!    back) and of the search table, and the `import_log` row (in the mail schema, so emptying the
//!    schema forgets the import too); then the commit;
//! 4. only then the old file and its side files are renamed to
//!    `mail.db.imported-<UTC time>` in the same directory (never deleted).
//!
//! Any failure before the commit leaves the mail schema empty and the file
//! untouched, and the server refuses to start (starting would show no
//! mailboxes and lose what only the file holds). A crash after the commit
//! leaves the `import_log` row: the next start finishes the rename and never
//! imports again. A mail schema already in use without an import of the
//! file keeps its data and the file is ignored with a warning; one holding
//! an import of another state of the file refuses to start.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result};
use wemailit_core::mail_import;
use wemailit_sql::{params, rusqlite, Conn, PgConfig};

use super::{
    check_id_range, check_lock_held, check_record_names, check_source, check_structure_with,
    check_value_sizes, copy_file_set, copy_table_with, ensure_import_log, finish_renames,
    import_record, imported_name, open_copy, quick_check_tables, record_import, regular_file_at,
    reset_sequences, schema_of, sqlite, sweep_scratch_in, utc_stamp, verify_table, Column, Fix,
    Heartbeat, ImportRecord, Limits, RenameOutcome, SchemaEntry, Scratch, ScratchName, Table,
    SIDE_SUFFIXES,
};
use crate::mail::MAIL_DB_FILE_NAME;
use crate::store;

/// The fixed scratch directory of earlier versions of this import, still
/// swept. Each run now has its own, see [`scratch_name`].
pub const SCRATCH_DIR: &str = "import-tmp-mail";

/// The scratch directories of the import into the mail schema `schema`:
/// `import-tmp-mail-<schema>-<run>`, new for each run (and [`SCRATCH_DIR`]).
/// Never the server import's: a copy one of them left behind never stands in
/// the other's way, and imports into different schemas never touch each
/// other's copies.
pub fn scratch_name(schema: &str) -> ScratchName {
    ScratchName::new(SCRATCH_DIR, SCRATCH_DIR, schema)
}

/// Days after an import from which the start-up log warns that the renamed
/// old file is still there.
pub const REMINDER_DAYS: i64 = 30;

/// The import's description of every table: [`mail_import::TABLES`] in this
/// module's terms, made once.
pub fn tables() -> &'static [Table] {
    static TABLES: OnceLock<Vec<Table>> = OnceLock::new();
    TABLES.get_or_init(|| {
        mail_import::TABLES
            .iter()
            .map(|t| Table {
                name: t.name,
                columns: Vec::leak(
                    t.columns
                        .iter()
                        .map(|c| {
                            let col = column(c);
                            match mail_import::value_limit(t.name, c) {
                                0 => col,
                                max => col.with_max_bytes(max),
                            }
                        })
                        .collect(),
                ),
                key: t.key,
                identity: t.identity,
                autoincrement: t.autoincrement,
                replaces_on: None,
            })
            .collect()
    })
}

fn column(c: &mail_import::Column) -> Column {
    use mail_import::Kind as K;
    match c.kind {
        K::Int => Column::int(c.name),
        K::Flag => Column::int_flag(c.name),
        K::Text => Column::text_fixed(c.name, Fix::Nul),
        K::Json => Column::text_fixed(c.name, Fix::Json),
        K::Key => Column::text_fixed(c.name, Fix::Key),
        K::KeyList => Column::text_fixed(c.name, Fix::KeyList),
        K::Blob => Column::blob(c.name),
        K::Rowid => Column::rowid(c.name),
    }
}

/// Test builds only: where [`import_at_start`] stops on purpose, to show what
/// a crash at that point leaves behind.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Fail inside the transaction, right after copying this table.
    FailAfterTable(&'static str),
    /// Fail inside the transaction, after the first batch of search
    /// documents.
    FailDuringSearch,
    /// Fail inside the transaction, just before the commit.
    FailBeforeCommit,
    /// Return right after the commit, before any rename.
    StopAfterCommit,
    /// Release the import lock right after the copy (as a lost connection
    /// would): the import must stop before its transaction.
    LoseLockAfterCopy,
    /// End the import's own database session right after the copy (as a
    /// lost connection would): the lock check fails on a dead connection and
    /// the import must stop before its transaction.
    LoseConnectionAfterCopy,
    /// Set the mail schema up (version 1, the baseline tables) in a
    /// transaction of its own just before the load, as an engine starting
    /// meanwhile would: the import must refuse.
    SetUpBeforeLoad,
}

/// Options of [`import_at_start`].
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Tests only: stop at this point (see [`Fault`]).
    #[doc(hidden)]
    pub fault: Option<Fault>,
    /// Bounds on what the old file may make the import do. `sqlite_time` is
    /// the base of SQLite's time budget; [`ImportOptions::time_per_gib`] is
    /// added per GiB of the file, up to [`ImportOptions::time_max`].
    pub limits: Limits,
    /// SQLite time allowed per GiB of the file (see `limits`).
    pub time_per_gib: Duration,
    /// The most SQLite time allowed, whatever the size.
    pub time_max: Duration,
    /// How often a server waiting for another server's import says so.
    pub lock_wait_log: Duration,
    /// How often a running import says it is still working.
    pub heartbeat: Duration,
    /// Messages whose search documents are written per round.
    pub search_batch: usize,
}

impl Default for ImportOptions {
    /// The limits (see docs/development.md, "Importing An Old mail.db"):
    /// files up to 256 GiB (a server's store holds up to 512 MiB of bodies
    /// per mailbox, plus calendars and contacts; the copy needs as much free
    /// space again), one value up to the engine's largest body (256 MiB),
    /// SQLite's checks and old migrations 10 minutes plus 1 minute per GiB,
    /// at most 6 hours.
    fn default() -> Self {
        Self {
            fault: None,
            limits: Limits {
                file_bytes: 256 * 1024 * 1024 * 1024,
                value_bytes: mail_import::MAX_VALUE_BYTES,
                sqlite_time: Duration::from_mins(10),
            },
            time_per_gib: Duration::from_mins(1),
            time_max: Duration::from_hours(6),
            lock_wait_log: store::IMPORT_WAIT_LOG,
            heartbeat: Duration::from_secs(30),
            search_batch: 500,
        }
    }
}

impl ImportOptions {
    /// SQLite's time budget for a file of `bytes`.
    fn sqlite_time(&self, bytes: u64) -> Duration {
        let gib = bytes.div_ceil(1024 * 1024 * 1024);
        let extra = self
            .time_per_gib
            .saturating_mul(u32::try_from(gib).unwrap_or(u32::MAX));
        self.limits
            .sqlite_time
            .saturating_add(extra)
            .min(self.time_max.max(self.limits.sqlite_time))
    }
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
    /// The mail schema was in use without an import: the old file is
    /// ignored.
    Ignored,
}

/// The refusal when another program set the mail schema up while this
/// server was importing: the schema is not empty, so the general "the schema
/// is still empty" context must not be added; the message says it all.
#[derive(Debug)]
struct SetUpMeanwhile(String);

impl std::fmt::Display for SetUpMeanwhile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SetUpMeanwhile {}

/// The import's own failure at the commit, when the connection was lost.
#[derive(Debug)]
struct CommitUnknown;

impl std::fmt::Display for CommitUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the connection was lost during the commit of the import")
    }
}

/// Context of a failure after the commit: the mail is in PostgreSQL, so
/// "nothing was changed" must not be said.
#[derive(Debug)]
struct Committed;

impl std::fmt::Display for Committed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the old mail store was imported into PostgreSQL and saved")
    }
}

/// Checks `mail.db` and its side files the way [`import_at_start`] does
/// (each a regular file or nothing; a link, a directory or a path that
/// cannot be checked is refused), without touching them: called before the
/// `server.db` import, so a start that would stop at `mail.db` stops before
/// that import commits.
///
/// # Errors
///
/// What [`import_at_start`] would refuse at these paths.
pub fn check_paths(data_dir: &Path) -> Result<()> {
    regular_file_at(&data_dir.join(MAIL_DB_FILE_NAME))?;
    for suffix in SIDE_SUFFIXES {
        regular_file_at(&data_dir.join(format!("{MAIL_DB_FILE_NAME}{suffix}")))?;
    }
    Ok(())
}

/// The import at start (see the module documentation). `mail_database` is
/// the mail store's connection (its schema named); `now` (Unix seconds)
/// stamps the record and the new file name. Connects on a plain thread of
/// its own, so it may be called from anywhere; does not connect at all when
/// there is no old file.
///
/// # Errors
///
/// When an old file is there and cannot be imported: the message says what
/// to do, and nothing was changed (the mail schema is still empty, the file
/// still has its name). A different `mail.db` beside an import of another
/// state of it. Also database and file errors.
pub fn import_at_start(
    data_dir: &Path,
    mail_database: &PgConfig,
    now: i64,
    options: &ImportOptions,
) -> Result<Outcome> {
    let schema = mail_database
        .schema()
        .context("no database schema configured for the mail store")?
        .to_owned();
    mail_import::migrate_lock_key(&schema)?;
    let path = data_dir.join(MAIL_DB_FILE_NAME);
    // Fails closed: a path that cannot be checked may hide the file.
    let present = regular_file_at(&path)?;
    let mut sides = false;
    for suffix in SIDE_SUFFIXES {
        sides |= regular_file_at(&data_dir.join(format!("{MAIL_DB_FILE_NAME}{suffix}")))?;
    }
    if !present && !sides {
        sweep(data_dir, &schema);
        return Ok(Outcome::NoOldFile);
    }
    let outcome = store::off_runtime(|| {
        let config = mail_database
            .clone()
            .with_lock_timeout(Some(wemailit_sql::DEFAULT_LOCK_TIMEOUT))
            .with_idle_in_transaction_timeout(Some(store::IDLE_IN_TRANSACTION_TIMEOUT));
        let conn = Conn::connect(&config).context("cannot connect to the mail store's database")?;
        store::check_encoding(&conn)?;
        // This session holds the import lock while it sits idle (the copy,
        // SQLite's checks): a timeout for idle sessions set on the role or
        // the database must not end it.
        conn.batch("SET idle_session_timeout = 0")?;
        wait_for_import_lock(&conn, &schema, options.lock_wait_log)?;
        sweep(data_dir, &schema);
        let in_use = store::has_version_table(&conn, &schema)? && store::schema_version(&conn)? > 0;
        if in_use {
            return match import_record(&conn, MAIL_DB_FILE_NAME)? {
                Some(record) => rename(data_dir, &record).map(Outcome::AlreadyImported),
                // Warned below, on the caller's thread.
                None => Ok(if present {
                    Outcome::Ignored
                } else {
                    Outcome::NoOldFile
                }),
            };
        }
        if !present {
            return Ok(Outcome::NoOldFile);
        }
        import(&conn, data_dir, &schema, now, options).map_err(|e| {
            if e.downcast_ref::<Committed>().is_some()
                || e.downcast_ref::<SetUpMeanwhile>().is_some()
            {
                e
            } else if e.downcast_ref::<CommitUnknown>().is_some() {
                e.context(format!(
                    "the import of the old mail store {} into PostgreSQL (schema \"{schema}\") \
                     may or may not have been saved: the connection was lost during its commit. \
                     The old file is untouched. Start again to find out: the server then \
                     finishes that import, or imports the file anew",
                    path.display()
                ))
            } else {
                e.context(format!(
                    "cannot import the old mail store {} into PostgreSQL (schema \"{schema}\"). \
                     Nothing was changed in the mail store: the old file is untouched and the \
                     schema is still empty (the server's own data stays as it is). The server \
                     does not start without its mail store (it would show no mailboxes and lose \
                     what only that file holds); fix the cause below and start again. To go \
                     back to the previous version instead, an old server.db this start imported \
                     must first get its name back (see docs/install.md, Upgrading To PostgreSQL)",
                    path.display()
                ))
            }
        })
    })?;
    if outcome == Outcome::Ignored {
        warn_ignored(&path, &schema);
    }
    Ok(outcome)
}

/// The session advisory key of the import into the mail schema `schema`.
fn import_lock_key(schema: &str) -> i64 {
    wemailit_sql::lock_key(&format!("wemailit.mail.import/{schema}"))
}

/// Takes the import lock of the mail schema for this session (released when
/// the connection closes, also on a crash), waiting as long as another
/// server holds it, with an info line every `log_every`.
fn wait_for_import_lock(conn: &Conn, schema: &str, log_every: Duration) -> Result<()> {
    let key = import_lock_key(schema);
    let mut logged: Option<std::time::Instant> = None;
    loop {
        let got: bool = conn
            .query_row("SELECT pg_try_advisory_lock(?1)", params![key], |r| {
                r.get(0)
            })
            .context("cannot take the import lock of the mail store")?;
        if got {
            return Ok(());
        }
        if logged.is_none_or(|at| at.elapsed() >= log_every) {
            tracing::info!(
                schema,
                "another WeMailIt server is importing an old mail store into this database \
                 schema; waiting for it to finish"
            );
            logged = Some(std::time::Instant::now());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Removes left-over scratch copies; a failure is a warning at every start
/// until the copy is gone.
fn sweep(data_dir: &Path, schema: &str) {
    if let Err(e) = sweep_scratch_in(data_dir, &scratch_name(schema), MAIL_DB_FILE_NAME) {
        tracing::warn!("{e:#}");
    }
}

fn warn_ignored(path: &Path, schema: &str) {
    tracing::warn!(
        file = %path.display(),
        schema,
        "an old mail store file is in the data directory, but the PostgreSQL schema already \
         holds the mail store (not imported from this file); this server ignores it. It still \
         holds cached mail of every mailbox: keep it where only the server's administrators can \
         read it"
    );
}

/// Finishes (or checks) the rename after an import, logging what happened;
/// a failed rename is logged and retried at the next start.
///
/// # Errors
///
/// A different `mail.db` at the old name: the schema holds an import of
/// another state of the file. The message gives both ways out.
fn rename(data_dir: &Path, record: &ImportRecord) -> Result<RenameOutcome> {
    if check_record_names(record, MAIL_DB_FILE_NAME).is_err() {
        tracing::warn!(
            "the import record of the old mail store names files WeMailIt never uses (it was \
             changed); the server leaves the files in the data directory as they are"
        );
        return Ok(RenameOutcome::Failed);
    }
    let new = data_dir.join(&record.renamed_to);
    Ok(match finish_renames(data_dir, MAIL_DB_FILE_NAME, record) {
        Ok(RenameOutcome::Renamed) => {
            tracing::info!(
                file = %new.display(),
                "the imported old mail store now has its new name"
            );
            RenameOutcome::Renamed
        }
        Ok(RenameOutcome::DifferentFile) => anyhow::bail!(
            "the mail store (PostgreSQL) holds an import of {old} made at {at} (UTC), but the \
             {old} now in the data directory {dir} is a different file: it changed after that \
             import (an older WeMailIt server ran on it again, or a backup was put back). \
             WeMailIt does not choose between them. To keep the mail store in PostgreSQL: move \
             {old} (with its -journal and -wal files, if any) out of the data directory, then \
             start again. To use the file instead: empty the mail store's database schema as \
             docs/install.md describes (Going Back), then start again; the file is imported anew",
            old = MAIL_DB_FILE_NAME,
            at = utc_stamp(record.finished_at),
            dir = data_dir.display()
        ),
        Ok(RenameOutcome::TargetTaken) => {
            tracing::warn!(
                file = %new.display(),
                "the imported old mail store (or one of its side files) is still under its old \
                 name, and its new name is taken by another file; this server ignores it. Move \
                 one of them away"
            );
            RenameOutcome::TargetTaken
        }
        Ok(other) => other,
        Err(e) => {
            tracing::warn!(
                "the old mail store was imported, but renaming it failed ({e:#}); the server \
                 ignores it and tries again at the next start"
            );
            RenameOutcome::Failed
        }
    })
}

/// The schema the engine's migrations made at `version` (the first
/// `version` migrations run on an empty in-memory database, foreign keys
/// off, as the engine ran them).
fn schema_at(version: usize) -> Result<Vec<SchemaEntry>> {
    let conn = rusqlite::Connection::open_in_memory().map_err(sqlite)?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .map_err(sqlite)?;
    for sql in &mail_import::sqlite_migrations()[..version] {
        conn.execute_batch(sql).map_err(sqlite)?;
    }
    schema_of(&conn)
}

/// The SQLite version of the copy, checked: 0 up to the last one this build
/// knows.
fn legacy_version(src: &rusqlite::Connection) -> Result<usize> {
    let version: i64 = src
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sqlite)?;
    let known = mail_import::sqlite_migrations().len();
    usize::try_from(version)
        .ok()
        .filter(|v| *v <= known)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "the old mail store has schema version {version}, newer than this server \
                 ({known}); upgrade WeMailIt"
            )
        })
}

/// Brings the copy from `from` to the last SQLite version with the engine's
/// migrations without the search index, as the engine ran them: foreign
/// keys off, one transaction each, no broken reference after each.
fn migrate_copy(src: &mut rusqlite::Connection, from: usize) -> Result<()> {
    let migrations = mail_import::import_sqlite_migrations();
    src.execute_batch("PRAGMA foreign_keys = OFF;")
        .map_err(sqlite)?;
    for (i, sql) in migrations.iter().enumerate().skip(from) {
        let tx = src.transaction().map_err(sqlite)?;
        if i + 1 == mail_import::ONE_OPEN_TRANSFER_VERSION {
            // Two open moves of one event cannot take the unique index:
            // refused by name, as the engine's own migration does.
            let ids: Vec<i64> = tx
                .prepare(mail_import::OPEN_TRANSFER_DUPLICATES)
                .and_then(|mut s| {
                    s.query_map([], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()
                })
                .map_err(sqlite)?;
            anyhow::ensure!(
                ids.is_empty(),
                "the old mail store cannot be imported: {}",
                mail_import::open_transfer_duplicates_message(&ids)
            );
        }
        tx.execute_batch(sql)
            .map_err(sqlite)
            .with_context(|| format!("migration {} of the old mail store failed", i + 1))?;
        let broken: i64 = tx
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .map_err(sqlite)?;
        anyhow::ensure!(
            broken == 0,
            "migration {} of the old mail store would leave {broken} broken references",
            i + 1
        );
        tx.pragma_update(None, "user_version", i64::try_from(i + 1)?)
            .map_err(sqlite)?;
        tx.commit().map_err(sqlite)?;
    }
    src.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(sqlite)?;
    Ok(())
}

/// Refuses, before the load, a row whose value in a column that is a whole
/// key of a PostgreSQL index ([`mail_import::INDEXED_TEXT_COLUMNS`]) is
/// longer than [`mail_import::MAX_INDEXED_TEXT_BYTES`]: PostgreSQL could not
/// store it, and such a row is not damage (an older engine kept DAV hrefs
/// up to 4,096 bytes and folder paths of any length). The message names the
/// table, the column and the row (SQLite `rowid`), never the value, and says
/// how to go on.
fn check_indexed_text(src: &rusqlite::Connection) -> Result<()> {
    let max = i64::try_from(mail_import::MAX_INDEXED_TEXT_BYTES)?;
    for (table, column) in mail_import::INDEXED_TEXT_COLUMNS {
        let sql = format!(
            "SELECT rowid, octet_length({c}) FROM {t} WHERE octet_length({c}) > ?1 \
             ORDER BY rowid LIMIT 1",
            c = super::ident(column)?,
            t = super::ident(table)?
        );
        let found: Option<(i64, i64)> = src
            .query_row(&sql, [max], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })
            .map_err(sqlite)
            .with_context(|| format!("cannot check the lengths in table {table}"))?;
        if let Some((rowid, len)) = found {
            anyhow::bail!(
                "table {table}, row {rowid} (SQLite rowid), column {column}: holds {len} bytes, \
                 more than the {max} bytes PostgreSQL keeps of a value it indexes. The old \
                 server kept it, but it cannot be imported. Nothing was imported. To go on, \
                 with WeMailIt stopped and on a backup copy of mail.db, delete that row (for \
                 example sqlite3 mail.db \"PRAGMA foreign_keys = ON; DELETE FROM {table} \
                 WHERE rowid = {rowid}\", which removes what belongs to it too; a \
                 folder, calendar, address book or contact the mail server still has comes \
                 back at the next sync) and start again, or move mail.db out of the data \
                 directory to start without what it holds (see docs/install.md, \"The Old Mail \
                 Store\")"
            );
        }
    }
    Ok(())
}

/// Each calendar's and address book's item count and bytes, counted again
/// from its items on the copy: what PostgreSQL's triggers keep (they start
/// at 0 and follow every insert, change and delete of an item). The copy's
/// migrations run with triggers off, so removals they made are not in the
/// old totals.
fn recount_totals(src: &rusqlite::Connection) -> Result<()> {
    src.execute_batch(
        "UPDATE dav_collections
            SET item_count = (SELECT count(*) FROM dav_items i
                               WHERE i.collection_id = dav_collections.id),
                item_bytes = (SELECT COALESCE(sum(i.size), 0) FROM dav_items i
                               WHERE i.collection_id = dav_collections.id);",
    )
    .map_err(sqlite)
    .context("cannot count the items of the old mail store's calendars and address books")
}

/// The import itself, holding the import lock.
#[allow(clippy::too_many_lines)] // the steps in order, as the module documentation lists them
fn import(
    conn: &Conn,
    data_dir: &Path,
    schema: &str,
    now: i64,
    options: &ImportOptions,
) -> Result<Outcome> {
    let path = data_dir.join(MAIL_DB_FILE_NAME);
    let tables = tables();
    let heartbeat = Heartbeat::start("the old mail store", options.heartbeat);
    tracing::info!(
        file = %path.display(),
        schema,
        "importing the old mail store into PostgreSQL; a large one takes a while, and the \
         server starts when this is done"
    );
    heartbeat.step("copying the file");
    let mut limits = options.limits;
    let mut scratch = Scratch::create_in(data_dir, &scratch_name(schema), MAIL_DB_FILE_NAME)?;
    let copied = copy_file_set(data_dir, MAIL_DB_FILE_NAME, &mut scratch, &limits)?;
    if options.fault == Some(Fault::LoseLockAfterCopy) {
        conn.query_row("SELECT pg_advisory_unlock_all()", (), |_| Ok(()))?;
    }
    if options.fault == Some(Fault::LoseConnectionAfterCopy) {
        // The server ends this session; the call itself fails with it.
        let _ = conn.query_row("SELECT pg_terminate_backend(pg_backend_pid())", (), |_| {
            Ok(())
        });
    }
    // The import lock is a session lock on `conn`, which sits idle while
    // SQLite works: checked after each long step, and before the load.
    let key = import_lock_key(schema);
    let alive = || check_lock_held(conn, key, "the old mail store");
    alive()?;
    limits.sqlite_time = options.sqlite_time(copied.bytes);
    tracing::info!(
        bytes = copied.bytes,
        "copied the old mail store; checking the copy"
    );
    let renamed_to = imported_name(MAIL_DB_FILE_NAME, now);
    let record = {
        heartbeat.step("checking the file");
        // Nothing in the file runs before `check_structure_with`: triggers
        // and views are off from the start, and SQLite's work until the rows
        // are read is bounded by the time budget.
        let (mut src, budget) = open_copy(&copied.path, &limits)?;
        let version = legacy_version(&src)?;
        let reference = schema_at(version)?;
        let unknown =
            check_structure_with(&src, &reference, &mail_import::is_sqlite_search_object)?;
        let present: Vec<Table> = tables
            .iter()
            .filter(|t| {
                reference
                    .iter()
                    .any(|e| e.kind == "table" && e.name == t.name)
            })
            .copied()
            .collect();
        quick_check_tables(&src, &present)?;
        alive()?;
        heartbeat.step("bringing the copy to the last SQLite version");
        migrate_copy(&mut src, version)
            .context("cannot bring the old mail store to the last SQLite version")?;
        recount_totals(&src)?;
        alive()?;
        heartbeat.step("checking the tables");
        check_source(&src, tables)?;
        check_indexed_text(&src)?;
        check_value_sizes(&src, tables, limits.value_bytes)?;
        check_id_range(&src, tables)?;
        // Only plain tables are read from here on, bounded by the file size.
        budget.disarm();
        // Last look before the transaction: still this session's lock.
        alive()?;
        if unknown > 0 {
            tracing::warn!(
                unknown,
                "the old mail store holds tables WeMailIt does not know; they are not imported \
                 (the renamed old file keeps them)"
            );
        }

        heartbeat.step("loading into PostgreSQL");
        if options.fault == Some(Fault::SetUpBeforeLoad) {
            let tx = conn.write_immediate(mail_import::migrate_lock_key(schema)?)?;
            mail_import::prepare_schema(&tx, schema)?;
            tx.batch(mail_import::baseline_tables())?;
            tx.execute("INSERT INTO schema_version VALUES (1, 0)", ())?;
            tx.commit()?;
        }
        let tx = conn.write_immediate(mail_import::migrate_lock_key(schema)?)?;
        let version_now = mail_import::prepare_schema(&tx, schema)?;
        // An engine sets the schema up holding the same lock: this means one
        // started meanwhile (another server on the same schema).
        if version_now != 0 {
            return Err(SetUpMeanwhile(format!(
                "another program set the mail store's database schema \"{schema}\" up while \
                 this server was importing {}; the file was not imported and is untouched. Stop \
                 the other server, empty the schema (see docs/install.md, Going Back) and start \
                 again, or move the file away to keep what is in the schema",
                path.display()
            ))
            .into());
        }
        let counts = load(&src, &tx, tables, &heartbeat, options, now)?;
        drop(src);
        let record = ImportRecord {
            source: MAIL_DB_FILE_NAME.to_owned(),
            source_bytes: copied.bytes,
            source_sha256: copied.sha256.clone(),
            legacy_version: i64::try_from(version)?,
            tables: serde_json::Value::Object(counts).to_string(),
            renamed_to,
            finished_at: now,
        };
        ensure_import_log(&tx)?;
        record_import(&tx, &record)?;
        if options.fault == Some(Fault::FailBeforeCommit) {
            anyhow::bail!("test fault before the commit");
        }
        heartbeat.step("saving");
        if let Err(e) = tx.commit() {
            return Err(if e.is_connection_lost() {
                anyhow::Error::new(e).context(CommitUnknown)
            } else {
                anyhow::Error::new(e).context("cannot commit the import")
            });
        }
        record
    };
    drop(heartbeat);
    if let Err(e) = scratch.clean() {
        tracing::warn!("{e:#}");
    }
    let rows = record_rows(&record);
    tracing::info!(
        schema,
        rows,
        "imported the old mail store into PostgreSQL and checked every row"
    );
    if options.fault == Some(Fault::StopAfterCommit) {
        return Ok(Outcome::Imported {
            record,
            renamed: false,
        });
    }
    let renamed =
        rename(data_dir, &record).map_err(|e| e.context(Committed))? == RenameOutcome::Renamed;
    Ok(Outcome::Imported { record, renamed })
}

/// Creates the baseline tables and runs the later migrations (the copy is
/// at the last SQLite version, so its rows have the last PostgreSQL shape:
/// see `mail_import::apply_later_migrations`), copies every table, resets
/// the sequences, writes the search documents, creates the baseline's
/// indexes and triggers, and checks every copied row. Returns the row count
/// of each table.
fn load(
    src: &rusqlite::Connection,
    tx: &wemailit_sql::Tx<'_>,
    tables: &[Table],
    heartbeat: &Heartbeat,
    options: &ImportOptions,
    now: i64,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    tx.batch(mail_import::baseline_tables())
        .context("cannot create the mail store's tables")?;
    // The engine's own migration step, one version after the other, in this
    // transaction.
    let known = mail_import::known_version()?;
    let reached = mail_import::apply_later_migrations(tx, now).map_err(|(version, e)| {
        anyhow::Error::new(e).context(format!("mail store migration {version} failed"))
    })?;
    anyhow::ensure!(
        reached == known,
        "the mail store's migrations end at {reached}, not {known}"
    );
    // The rows a new store starts with (`meta`) give way to the file's own.
    tx.execute("DELETE FROM meta", ())?;
    let mut copies = Vec::with_capacity(tables.len());
    let mut counts = serde_json::Map::new();
    for table in tables {
        heartbeat.table("copying", table.name);
        let copy = copy_table_with(src, tx, table, Some(heartbeat))?;
        tracing::info!(
            table = table.name,
            rows = copy.rows,
            bytes = copy.bytes,
            "imported a table of the old mail store"
        );
        counts.insert(table.name.to_owned(), copy.rows.into());
        copies.push(copy);
        if options.fault == Some(Fault::FailAfterTable(table.name)) {
            anyhow::bail!("test fault after table {}", table.name);
        }
    }
    for table in tables {
        reset_sequences(src, tx, table)?;
    }
    let documents = write_search(tx, heartbeat, options)?;
    counts.insert(mail_import::SEARCH_TABLE.to_owned(), documents.into());
    heartbeat.step("creating the indexes");
    tx.batch(mail_import::baseline_indexes())
        .context("cannot create the mail store's indexes and triggers")?;
    for (table, copy) in tables.iter().zip(&copies) {
        heartbeat.table("checking", table.name);
        verify_table(tx, table, copy)?;
    }
    let messages = copies
        .iter()
        .find(|c| c.table == "messages")
        .map_or(0, |c| c.rows);
    let written: i64 = tx.query_row("SELECT count(*) FROM message_search", (), |r| r.get(0))?;
    anyhow::ensure!(
        u64::try_from(written).ok() == Some(messages) && documents == messages,
        "the search index holds {written} documents for {messages} messages after the import"
    );
    Ok(counts)
}

/// The most bytes of subjects, address lists, previews and body texts one
/// round of [`write_search`] takes (the store then reads them a few messages
/// at a time).
const SEARCH_ROUND_BYTES: i64 = 32 * 1024 * 1024;

/// Writes the search document of every message, in rounds of
/// `options.search_batch`, as the store writes them. Returns how many.
fn write_search(
    tx: &wemailit_sql::Tx<'_>,
    heartbeat: &Heartbeat,
    options: &ImportOptions,
) -> Result<u64> {
    heartbeat.table("writing the search index", "messages");
    let batch = i64::try_from(options.search_batch.max(1))?;
    // The first id of the next round (inclusive, so a message with id
    // `i64::MIN` is not skipped).
    let mut from = i64::MIN;
    let mut done = 0u64;
    loop {
        // Each message with the size of what its document is made from: a
        // round ends at `search_batch` messages or SEARCH_ROUND_BYTES,
        // whichever comes first (at least one message), so a few huge rows
        // never sit in memory together.
        let sized: Vec<(i64, i64)> = tx.query_map(
            "SELECT m.id,
                    (COALESCE(octet_length(m.subject), 0)::bigint
                     + COALESCE(octet_length(m.from_json), 0)
                     + COALESCE(octet_length(m.to_json), 0) + COALESCE(octet_length(m.cc_json), 0)
                     + COALESCE(octet_length(m.snippet), 0)
                     + COALESCE((SELECT octet_length(b.search_text) FROM message_bodies b
                                  WHERE b.message_id = m.id), 0))::bigint
               FROM messages m WHERE m.id >= ?1 ORDER BY m.id LIMIT ?2",
            params![from, batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut ids = Vec::with_capacity(sized.len());
        let mut bytes = 0i64;
        for (id, size) in sized {
            if !ids.is_empty() && bytes.saturating_add(size) > SEARCH_ROUND_BYTES {
                break;
            }
            bytes = bytes.saturating_add(size);
            ids.push(id);
        }
        let Some(&last) = ids.last() else {
            break;
        };
        mail_import::rebuild_search(tx, &ids)
            .context("cannot write the search index of the imported mail")?;
        done += ids.len() as u64;
        heartbeat.rows(ids.len() as u64);
        if options.fault == Some(Fault::FailDuringSearch) {
            anyhow::bail!("test fault while writing the search index");
        }
        // `i64::MAX` was the last possible id: nothing comes after it.
        let Some(next) = last.checked_add(1) else {
            break;
        };
        from = next;
    }
    tracing::info!(
        messages = done,
        "wrote the search index of the imported mail"
    );
    Ok(done)
}

fn record_rows(record: &ImportRecord) -> u64 {
    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&record.tables).map_or(
        0,
        |m| {
            m.iter()
                .filter(|(k, _)| k.as_str() != mail_import::SEARCH_TABLE)
                .filter_map(|(_, v)| v.as_u64())
                .sum()
        },
    )
}

/// Unix seconds of a `YYYYMMDDTHHMMSSZ` stamp ([`utc_stamp`]).
fn parse_stamp(stamp: &str) -> Option<i64> {
    let b = stamp.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = stamp.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    let (y, m, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (hh, mm, ss) = (num(9..11)?, num(11..13)?, num(13..15)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// The start-up reminder: each renamed old mail store still in the data
/// directory (`mail.db.imported-<UTC time>`) is logged at every start (a
/// warning from [`REMINDER_DAYS`] after its import on). Looks at file names
/// only; never connects, never deletes anything.
pub fn remind(data_dir: &Path, now: i64) {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    let prefix = format!("{MAIL_DB_FILE_NAME}.imported-");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(at) = name.strip_prefix(&prefix).and_then(parse_stamp) else {
            continue;
        };
        if !matches!(entry.file_type(), Ok(t) if t.is_file()) {
            continue;
        }
        let file = data_dir.join(name);
        let days = (now - at).max(0) / 86_400;
        if days >= REMINDER_DAYS {
            tracing::warn!(
                file = %file.display(),
                days,
                "the old mail store was imported into PostgreSQL {days} days ago and is still \
                 kept in the data directory. WeMailIt never deletes it. It holds cached mail of \
                 every mailbox: once you no longer need to go back, delete it (with its -journal, \
                 -wal or -shm files, if any), or move it where only administrators can read it"
            );
        } else {
            tracing::info!(
                file = %file.display(),
                days,
                "the old mail store (imported into PostgreSQL) is kept in the data directory; \
                 WeMailIt never deletes it"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_read_back() {
        for secs in [0, 951_782_400, 1_800_000_000, 1_234_567_890] {
            assert_eq!(parse_stamp(&utc_stamp(secs)), Some(secs));
        }
        assert_eq!(parse_stamp("20261301T000000Z"), None);
        assert_eq!(parse_stamp("2026010xT000000Z"), None);
        assert_eq!(parse_stamp("20260101T000000Z-wal"), None);
    }

    #[test]
    fn the_time_budget_grows_with_the_file_and_is_bounded() {
        let o = ImportOptions::default();
        assert_eq!(o.sqlite_time(0), Duration::from_mins(10));
        assert_eq!(o.sqlite_time(1), Duration::from_mins(11));
        assert_eq!(
            o.sqlite_time(10 * 1024 * 1024 * 1024),
            Duration::from_mins(20)
        );
        assert_eq!(o.sqlite_time(u64::MAX), Duration::from_hours(6));
    }
}
