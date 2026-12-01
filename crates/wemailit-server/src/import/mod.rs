//! Carrying an old SQLite database over into PostgreSQL.
//!
//! The server's own store moved from `<data dir>/server.db` to a PostgreSQL
//! schema; [`server`] imports such a file at start. This module holds the parts
//! that do not depend on which file it is, so the import of the mail store
//! (`mail.db`) can use them too:
//!
//! - [`Table`] and [`Column`]: a fixed, code-defined description of each table
//!   (never read from the file: the file is untrusted input, and a hostile one
//!   must not be able to put table or column names into SQL);
//! - [`copy_file_set`]: a byte-for-byte copy of the old file and its side files
//!   into a private scratch directory ([`Scratch`]), so the original is never
//!   opened by SQLite and stays unchanged; [`open_copy`] opens that copy with
//!   SQLite's defensive settings (a hot journal or a WAL is applied to the copy
//!   only);
//! - [`check_source`]: every described table is a real table with exactly the
//!   described columns;
//! - [`copy_table`]: rows from SQLite into PostgreSQL inside the caller's
//!   transaction, with every value checked against the column's kind, and a
//!   digest of what was read; [`reset_sequences`]: identity sequences moved
//!   past the loaded ids; [`verify_table`]: row count and the same digest read
//!   back from PostgreSQL;
//! - [`ImportRecord`] with [`ensure_import_log`], [`record_import`] and
//!   [`import_record`]: the `import_log` row, written in the import's own
//!   transaction, that marks an import as done (so it never runs twice) and
//!   names the file the old database is renamed to;
//! - [`finish_renames`]: the rename of the old file and its side files after
//!   the commit (retried at every start until it is done; nothing is ever
//!   deleted) and [`imported_name`] for the new name.
//!
//! Errors and log lines name tables, columns and SQLite row ids (`rowid`),
//! never a value: the old files hold password hashes, token hashes and sealed
//! secrets.

pub mod server;

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use wemailit_sql::rusqlite::{self, types::ValueRef as SqliteValue, Connection, OpenFlags};
use wemailit_sql::{params, Conn, OptionalExt, Value, ValueRef};

/// The side files SQLite may keep next to a database file. `-journal` and
/// `-wal` hold committed or half-written changes and are copied with the
/// file; `-shm` is only an index SQLite rebuilds, so it is renamed with the
/// file but not copied.
pub const SIDE_SUFFIXES: [&str; 3] = ["-journal", "-wal", "-shm"];

/// The side files copied with the database file (see [`SIDE_SUFFIXES`]).
const COPIED_SUFFIXES: [&str; 2] = ["-journal", "-wal"];

/// The scratch directory inside the data directory, for copies of old files.
pub const SCRATCH_DIR: &str = "import-tmp";

/// What a column holds, in both databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// SQLite `INTEGER`, PostgreSQL `BIGINT` (or any integer type).
    Int,
    /// SQLite `INTEGER` 0 or 1, PostgreSQL `BOOLEAN`.
    Bool,
    /// UTF-8 text without U+0000 in both.
    Text,
    /// SQLite `BLOB`, PostgreSQL `BYTEA`.
    Blob,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Int => "an integer",
            Self::Bool => "0 or 1",
            Self::Text => "text",
            Self::Blob => "bytes",
        }
    }
}

/// One column of a [`Table`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// The column's name in PostgreSQL (and in SQLite, unless `from_rowid`).
    pub name: &'static str,
    /// What it holds.
    pub kind: Kind,
    /// Filled from the SQLite row's `rowid` (a `seq` column that keeps the
    /// order the old code read by `rowid`), not from a SQLite column.
    pub from_rowid: bool,
}

impl Column {
    /// An integer column.
    pub const fn int(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Int,
            from_rowid: false,
        }
    }

    /// A flag: 0/1 in SQLite, `BOOLEAN` in PostgreSQL.
    pub const fn flag(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Bool,
            from_rowid: false,
        }
    }

    /// A text column.
    pub const fn text(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Text,
            from_rowid: false,
        }
    }

    /// A bytes column.
    pub const fn blob(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Blob,
            from_rowid: false,
        }
    }

    /// An integer column in PostgreSQL filled from the SQLite `rowid`.
    pub const fn rowid(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Int,
            from_rowid: true,
        }
    }
}

/// One table, the same in the old SQLite file (after its own migrations)
/// and in PostgreSQL (after the baseline's tables part). Defined in code only.
#[derive(Debug, Clone, Copy)]
pub struct Table {
    /// The table's name in both databases.
    pub name: &'static str,
    /// Every column, in PostgreSQL's order.
    pub columns: &'static [Column],
    /// Columns that identify a row (the primary key): rows are read in this
    /// order on both sides (bytes order for text and blobs), which the
    /// digest of [`copy_table`] and [`verify_table`] depends on.
    pub key: &'static [&'static str],
    /// Identity columns whose sequences [`reset_sequences`] moves past the
    /// loaded values.
    pub identity: &'static [&'static str],
    /// SQLite `AUTOINCREMENT`: the high-water mark in `sqlite_sequence`
    /// counts too, so ids of deleted rows are not handed out again.
    pub autoincrement: bool,
    /// The PostgreSQL schema already holds this table's default row (the
    /// one-row tables): loaded rows replace it on a conflict of this column.
    pub replaces_on: Option<&'static str>,
}

impl Table {
    fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// The columns read from SQLite (all but the `rowid` ones).
    fn sqlite_columns(&self) -> impl Iterator<Item = &Column> {
        self.columns.iter().filter(|c| !c.from_rowid)
    }
}

/// A name from a [`Table`], checked and double-quoted for SQL. The names are
/// constants of this crate, but checked anyway: nothing else ever reaches
/// SQL text here.
fn ident(name: &str) -> Result<String> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit();
    anyhow::ensure!(ok, "invalid table or column name in the import description");
    Ok(format!("\"{name}\""))
}

/// The `ORDER BY` of a table's key, for SQLite (`sqlite: true`, byte order
/// for text whatever collation the file declares) or PostgreSQL (`COLLATE
/// "C"`, also byte order).
fn order_by(table: &Table, sqlite: bool) -> Result<String> {
    let mut parts = Vec::new();
    for key in table.key {
        let column = table
            .column(key)
            .ok_or_else(|| anyhow!("key column of {} is not described", table.name))?;
        let name = if column.from_rowid && sqlite {
            "rowid".to_owned()
        } else {
            ident(key)?
        };
        parts.push(match (column.kind, sqlite) {
            (Kind::Text, true) => format!("{name} COLLATE BINARY"),
            (Kind::Text, false) => format!("{name} COLLATE \"C\""),
            _ => name,
        });
    }
    anyhow::ensure!(!parts.is_empty(), "table {} has no key", table.name);
    Ok(parts.join(", "))
}

/// A SQLite error, rendered without SQLite's own message.
fn sqlite(e: rusqlite::Error) -> anyhow::Error {
    wemailit_sql::Error::from(e).into()
}

// ---------------------------------------------------------------------------
// Copying the old file
// ---------------------------------------------------------------------------

/// A private directory in the data directory holding copies of old files.
/// The copies hold secrets (hashes and sealed values), so the directory and
/// files are owner-only on Unix, and the files this import made are removed
/// when it drops (they are this import's own copies; the old files
/// themselves are never removed).
#[derive(Debug)]
pub struct Scratch {
    dir: PathBuf,
    made: Vec<PathBuf>,
}

impl Scratch {
    /// Creates `<data dir>/import-tmp` if needed and removes copies of
    /// `file_name` (and its side files) a crashed import left there.
    ///
    /// # Errors
    ///
    /// When the directory cannot be created or is not a plain directory, or
    /// a left-over copy cannot be removed.
    pub fn create(data_dir: &Path, file_name: &str) -> Result<Self> {
        let dir = data_dir.join(SCRATCH_DIR);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => bail!(
                "{} exists but is not a directory; move it away so the import can use that name",
                dir.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let builder = std::fs::DirBuilder::new();
                // Only the owner may look inside (the mode is Unix only).
                #[cfg(unix)]
                let builder = {
                    use std::os::unix::fs::DirBuilderExt as _;
                    let mut builder = builder;
                    builder.mode(0o700);
                    builder
                };
                builder
                    .create(&dir)
                    .with_context(|| format!("cannot create {}", dir.display()))?;
            }
            Err(e) => bail!("cannot check {}: {}", dir.display(), e.kind()),
        }
        let mut scratch = Self {
            dir,
            made: Vec::new(),
        };
        for name in std::iter::once(file_name.to_owned()).chain(
            SIDE_SUFFIXES
                .iter()
                .map(|suffix| format!("{file_name}{suffix}")),
        ) {
            let path = scratch.dir.join(name);
            if std::fs::symlink_metadata(&path).is_ok() {
                scratch.made.push(path);
            }
        }
        scratch.remove_copies()?;
        Ok(scratch)
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Removes the copies made so far (and the directory, when empty). Close
    /// every SQLite connection to them first.
    ///
    /// # Errors
    ///
    /// When a copy cannot be removed.
    pub fn clean(&mut self) -> Result<()> {
        self.remove_copies()?;
        // Only when empty: anything else in it is not ours to remove.
        let _ = std::fs::remove_dir(&self.dir);
        Ok(())
    }

    fn remove_copies(&mut self) -> Result<()> {
        for path in self.made.drain(..) {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => bail!(
                    "cannot remove the import's own copy {}: {}",
                    path.display(),
                    e.kind()
                ),
            }
        }
        Ok(())
    }

    /// A new owner-only file in the directory, remembered for removal.
    fn create_file(&mut self, name: &str) -> Result<(PathBuf, std::fs::File)> {
        let path = self.dir.join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        self.made.push(path.clone());
        Ok((path, file))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = self.clean() {
            tracing::warn!("{e:#}");
        }
    }
}

/// What [`copy_file_set`] copied.
#[derive(Debug)]
pub struct CopiedFile {
    /// The copy of the database file (side files beside it).
    pub path: PathBuf,
    /// Size of the original database file.
    pub bytes: u64,
    /// SHA-256 of the original database file, lowercase hex.
    pub sha256: String,
}

/// Whether a regular file is at `path`: `Ok(false)` when nothing is there,
/// an error when something else is (a link, a directory) or the path cannot
/// be checked (fails closed: an unreadable path may hide the file).
///
/// # Errors
///
/// As described.
pub fn regular_file_at(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => bail!(
            "{} is not a regular file (a link or a directory); WeMailIt does not follow links \
             here. Put the file itself there, or move it away",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => bail!("cannot check {}: {}", path.display(), e.kind()),
    }
}

/// Size and modification time, to tell whether a file changed while read.
fn stamp(path: &Path) -> Result<Option<(u64, Option<std::time::SystemTime>)>> {
    if !regular_file_at(path)? {
        return Ok(None);
    }
    let m = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some((m.len(), m.modified().ok())))
}

/// Copies one regular file into `to`, returning its size and SHA-256. The
/// file is opened read-only and checked to be the regular file that was
/// looked at (not a link swapped in meanwhile).
fn copy_one(from: &Path, to: &mut std::fs::File) -> Result<(u64, String)> {
    let before = std::fs::symlink_metadata(from)
        .with_context(|| format!("cannot read {}", from.display()))?;
    let mut file =
        std::fs::File::open(from).with_context(|| format!("cannot open {}", from.display()))?;
    let opened = file
        .metadata()
        .with_context(|| format!("cannot read {}", from.display()))?;
    anyhow::ensure!(
        opened.is_file() && before.is_file(),
        "{} is not a regular file",
        from.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        anyhow::ensure!(
            opened.dev() == before.dev() && opened.ino() == before.ino(),
            "{} changed while it was opened",
            from.display()
        );
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("cannot read {}", from.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])
            .context("cannot write the import's copy")?;
        total += n as u64;
    }
    to.sync_all().context("cannot write the import's copy")?;
    Ok((total, hex(hash.finish().as_ref())))
}

/// Lowercase hex.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// SHA-256 of a regular file, lowercase hex.
///
/// # Errors
///
/// When the file cannot be read.
pub fn file_sha256(path: &Path) -> Result<String> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex(hash.finish().as_ref()))
}

/// Copies `<data dir>/<file_name>` and its `-journal` / `-wal` side files
/// byte for byte into `scratch` (reading only: SQLite never opens the
/// original, so it stays unchanged, locks and all). Fails when the original
/// changed while being copied (another program still writing it).
///
/// # Errors
///
/// File errors, a file that is not a regular file, or a change during the copy.
pub fn copy_file_set(
    data_dir: &Path,
    file_name: &str,
    scratch: &mut Scratch,
) -> Result<CopiedFile> {
    let main = data_dir.join(file_name);
    let sides: Vec<(String, PathBuf)> = COPIED_SUFFIXES
        .iter()
        .map(|s| {
            (
                format!("{file_name}{s}"),
                data_dir.join(format!("{file_name}{s}")),
            )
        })
        .collect();
    let before_main = stamp(&main)?.ok_or_else(|| anyhow!("{} is gone", main.display()))?;
    let before_sides = sides
        .iter()
        .map(|(_, p)| stamp(p))
        .collect::<Result<Vec<_>>>()?;

    let (copy, mut out) = scratch.create_file(file_name)?;
    let (bytes, sha256) = copy_one(&main, &mut out)?;
    drop(out);
    for ((name, path), before) in sides.iter().zip(&before_sides) {
        if before.is_some() {
            let (_, mut out) = scratch.create_file(name)?;
            copy_one(path, &mut out)?;
        }
    }

    let after_main = stamp(&main)?;
    let after_sides = sides
        .iter()
        .map(|(_, p)| stamp(p))
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(
        after_main == Some(before_main) && after_sides == before_sides && bytes == before_main.0,
        "{} changed while it was being read; is an older WeMailIt server still running on \
         this data directory? Stop it, then start this one again",
        main.display()
    );
    Ok(CopiedFile {
        path: copy,
        bytes,
        sha256,
    })
}

/// Opens the copy made by [`copy_file_set`] read-write (SQLite applies a hot
/// journal or a WAL to the copy here), with SQLite's defensive mode on and
/// the file's own schema untrusted (functions with side effects cannot run
/// from its views or triggers), then checks that it is not damaged.
///
/// # Errors
///
/// SQLite errors, or a damaged file.
pub fn open_copy(path: &Path) -> Result<Connection> {
    use rusqlite::config::DbConfig;
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sqlite)
    .context("cannot open the copy of the old database")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(sqlite)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(sqlite)?;
    let check: String = conn
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(sqlite)
        .context("the old database cannot be read; it is damaged or not a SQLite database")?;
    anyhow::ensure!(
        check == "ok",
        "the old database is damaged (SQLite's quick check failed)"
    );
    Ok(conn)
}

/// Checks the source before copying: each described table is a table (not a
/// view) with exactly the described columns, and no foreign key points
/// nowhere. Returns how many tables the file has that are not described
/// (their names are not shown: they come from the file).
///
/// # Errors
///
/// A missing table or column, an unexpected column, a broken reference.
pub fn check_source(src: &Connection, tables: &[Table]) -> Result<usize> {
    for table in tables {
        let kind: Option<String> = src
            .query_row(
                "SELECT type FROM sqlite_master WHERE name = ?1",
                [table.name],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })
            .map_err(sqlite)?;
        anyhow::ensure!(
            kind.as_deref() == Some("table"),
            "the old database has no table {}",
            table.name
        );
        let mut stmt = src
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .map_err(sqlite)?;
        let found: Vec<String> = stmt
            .query_map([table.name], |r| r.get::<_, String>(0))
            .map_err(sqlite)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sqlite)?;
        let missing: Vec<&str> = table
            .sqlite_columns()
            .map(|c| c.name)
            .filter(|name| !found.iter().any(|f| f == name))
            .collect();
        let unexpected = found
            .iter()
            .filter(|f| !table.sqlite_columns().any(|c| c.name == f.as_str()))
            .count();
        anyhow::ensure!(
            missing.is_empty() && unexpected == 0,
            "table {} of the old database does not have the expected columns ({} missing: {}; \
             {unexpected} unknown)",
            table.name,
            missing.len(),
            missing.join(", ")
        );
    }
    let broken: Option<String> = src
        .query_row(
            "SELECT \"table\" FROM pragma_foreign_key_check LIMIT 1",
            [],
            |r| r.get(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
        .map_err(sqlite)?;
    if let Some(name) = broken {
        // Named only when it is one of ours (the name comes from the file).
        let shown = tables
            .iter()
            .find(|t| t.name == name)
            .map_or("a table", |t| t.name);
        bail!(
            "{shown} of the old database refers to a row that does not exist (a broken reference)"
        );
    }
    let mut stmt = src
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .map_err(sqlite)?;
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(sqlite)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sqlite)?;
    Ok(names
        .iter()
        .filter(|n| !n.starts_with("sqlite_") && !tables.iter().any(|t| t.name == n.as_str()))
        .count())
}

// ---------------------------------------------------------------------------
// Copying rows
// ---------------------------------------------------------------------------

/// Most rows in one `INSERT` (fewer for wide tables: PostgreSQL takes at most
/// 65535 parameters per statement).
const BATCH_ROWS: usize = 200;
/// Bytes of values after which a batch is sent early (large blobs).
const BATCH_BYTES: usize = 8 * 1024 * 1024;

/// What [`copy_table`] read and loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCopy {
    /// The table.
    pub table: &'static str,
    /// Rows read from SQLite (and inserted).
    pub rows: u64,
    /// Bytes of text and blob values.
    pub bytes: u64,
    /// The rows' digest (see [`RowDigest`]), lowercase hex.
    pub digest: String,
    /// The largest `rowid` read (for tables without an identity column it is
    /// still reported).
    pub max_rowid: Option<i64>,
}

/// A digest of rows in key order: every value as a kind tag, then its length
/// and bytes (integers and flags as 8 big-endian bytes, a flag as 0 or 1).
/// The same encoding on both sides, so equal digests mean equal rows.
struct RowDigest(ring::digest::Context);

impl RowDigest {
    fn new() -> Self {
        Self(ring::digest::Context::new(&ring::digest::SHA256))
    }

    fn null(&mut self) {
        self.0.update(&[0]);
    }

    fn int(&mut self, i: i64) {
        self.0.update(&[1]);
        self.0.update(&i.to_be_bytes());
    }

    fn bytes(&mut self, tag: u8, b: &[u8]) {
        self.0.update(&[tag]);
        self.0.update(&(b.len() as u64).to_be_bytes());
        self.0.update(b);
    }

    fn finish(self) -> String {
        hex(self.0.finish().as_ref())
    }
}

/// One value read from SQLite, checked against its column: the kind, 0/1 for
/// flags, UTF-8 without U+0000 for text. The error names the table, the
/// column and the row's `rowid`, never the value.
fn convert(table: &Table, column: &Column, rowid: i64, v: SqliteValue<'_>) -> Result<Value> {
    let fail = |what: &str| {
        anyhow!(
            "table {}, row {rowid} (SQLite rowid), column {}: {what}",
            table.name,
            column.name
        )
    };
    Ok(match (column.kind, v) {
        (_, SqliteValue::Null) => Value::Null,
        (Kind::Int, SqliteValue::Integer(i)) => Value::Integer(i),
        (Kind::Bool, SqliteValue::Integer(0)) => Value::Bool(false),
        (Kind::Bool, SqliteValue::Integer(1)) => Value::Bool(true),
        (Kind::Bool, SqliteValue::Integer(_)) => {
            return Err(fail(
                "holds a number other than 0 or 1 where a yes/no flag belongs",
            ))
        }
        (Kind::Text, SqliteValue::Text(b)) => {
            let s = std::str::from_utf8(b).map_err(|_| {
                fail("holds text that is not valid UTF-8; the old file looks damaged")
            })?;
            if s.contains('\0') {
                return Err(fail(
                    "holds text with a NUL character (U+0000), which PostgreSQL cannot store; the \
                     old file looks damaged",
                ));
            }
            Value::Text(s.to_owned())
        }
        (Kind::Blob, SqliteValue::Blob(b)) => Value::Blob(b.to_vec()),
        (kind, other) => {
            let found = match other {
                SqliteValue::Integer(_) => "an integer",
                SqliteValue::Real(_) => "a real number",
                SqliteValue::Text(_) => "text",
                SqliteValue::Blob(_) => "bytes",
                SqliteValue::Null => "nothing",
            };
            return Err(fail(&format!(
                "holds {found} where {} belongs",
                kind.name()
            )));
        }
    })
}

fn digest_value(d: &mut RowDigest, v: ValueRef<'_>) -> Result<()> {
    match v {
        ValueRef::Null => d.null(),
        ValueRef::Integer(i) => d.int(i),
        ValueRef::Bool(b) => d.int(i64::from(b)),
        ValueRef::Text(s) => d.bytes(3, s.as_bytes()),
        ValueRef::Blob(b) => d.bytes(4, b),
        other => bail!("unexpected {} value", other.kind()),
    }
    Ok(())
}

fn value_bytes(v: &Value) -> usize {
    match v {
        Value::Text(s) => s.len(),
        Value::Blob(b) => b.len(),
        _ => 8,
    }
}

/// The `INSERT` for `rows` rows of `table`.
fn insert_sql(table: &Table, rows: usize) -> Result<String> {
    let n = table.columns.len();
    let names = table
        .columns
        .iter()
        .map(|c| ident(c.name))
        .collect::<Result<Vec<_>>>()?;
    let mut sql = format!(
        "INSERT INTO {} ({}) VALUES ",
        ident(table.name)?,
        names.join(", ")
    );
    for r in 0..rows {
        if r > 0 {
            sql.push_str(", ");
        }
        sql.push('(');
        for c in 0..n {
            if c > 0 {
                sql.push_str(", ");
            }
            let _ = write!(sql, "?{}", r * n + c + 1);
        }
        sql.push(')');
    }
    if let Some(key) = table.replaces_on {
        let _ = write!(sql, " ON CONFLICT ({}) DO UPDATE SET ", ident(key)?);
        let sets = table
            .columns
            .iter()
            .filter(|c| c.name != key)
            .map(|c| ident(c.name).map(|q| format!("{q} = EXCLUDED.{q}")))
            .collect::<Result<Vec<_>>>()?;
        sql.push_str(&sets.join(", "));
    }
    Ok(sql)
}

/// Inserts one batch inside a savepoint; when it fails, finds the first row
/// that fails alone and names it (its `rowid`) in the error.
fn insert_batch(
    tx: &wemailit_sql::Tx<'_>,
    table: &Table,
    batch: &mut Vec<(i64, Vec<Value>)>,
) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let sql = insert_sql(table, batch.len())?;
    let values: Vec<Value> = batch
        .iter()
        .flat_map(|(_, row)| row.iter().cloned())
        .collect();
    let all = tx.savepoint(|sp| sp.execute(&sql, values.clone()));
    if let Err(batch_error) = all {
        let one = insert_sql(table, 1)?;
        for (rowid, row) in batch.iter() {
            if let Err(e) = tx.savepoint(|sp| sp.execute(&one, row.clone())) {
                return Err(anyhow!(e).context(format!(
                    "table {}, row {rowid} (SQLite rowid): PostgreSQL refused the row",
                    table.name
                )));
            }
        }
        return Err(anyhow!(batch_error)
            .context(format!("table {}: PostgreSQL refused the rows", table.name)));
    }
    batch.clear();
    Ok(())
}

/// Copies every row of `table` from `src` into the same table in the open
/// PostgreSQL transaction `tx`, in key order, checking each value
/// ([`Kind`]). Returns the count and the digest of what was read.
///
/// # Errors
///
/// SQLite or PostgreSQL errors, or a value that does not fit its column
/// (named by table, column and `rowid`, never by value).
pub fn copy_table(src: &Connection, tx: &wemailit_sql::Tx<'_>, table: &Table) -> Result<TableCopy> {
    let selected = table
        .sqlite_columns()
        .map(|c| ident(c.name))
        .collect::<Result<Vec<_>>>()?;
    let sql = format!(
        "SELECT rowid, {} FROM {} ORDER BY {}",
        selected.join(", "),
        ident(table.name)?,
        order_by(table, true)?
    );
    let per_batch = BATCH_ROWS.min(32_000 / table.columns.len().max(1)).max(1);
    let mut stmt = src
        .prepare(&sql)
        .map_err(sqlite)
        .with_context(|| format!("cannot read table {} of the old database", table.name))?;
    let mut rows = stmt.query([]).map_err(sqlite)?;
    let mut digest = RowDigest::new();
    let mut copy = TableCopy {
        table: table.name,
        rows: 0,
        bytes: 0,
        digest: String::new(),
        max_rowid: None,
    };
    let mut batch: Vec<(i64, Vec<Value>)> = Vec::new();
    let mut batch_bytes = 0usize;
    while let Some(row) = rows.next().map_err(sqlite)? {
        let SqliteValue::Integer(rowid) = row.get_ref(0).map_err(sqlite)? else {
            bail!("table {}: a row has no integer rowid", table.name);
        };
        let mut values = Vec::with_capacity(table.columns.len());
        let mut source = 1;
        for column in table.columns {
            let v = if column.from_rowid {
                Value::Integer(rowid)
            } else {
                let raw = row.get_ref(source).map_err(sqlite)?;
                source += 1;
                convert(table, column, rowid, raw)?
            };
            digest_value(&mut digest, v.as_ref())?;
            let size = value_bytes(&v);
            batch_bytes += size;
            if matches!(v, Value::Text(_) | Value::Blob(_)) {
                copy.bytes += size as u64;
            }
            values.push(v);
        }
        copy.rows += 1;
        copy.max_rowid = Some(copy.max_rowid.map_or(rowid, |m: i64| m.max(rowid)));
        batch.push((rowid, values));
        if batch.len() >= per_batch || batch_bytes >= BATCH_BYTES {
            insert_batch(tx, table, &mut batch)?;
            batch_bytes = 0;
        }
    }
    insert_batch(tx, table, &mut batch)?;
    copy.digest = digest.finish();
    Ok(copy)
}

/// Moves each identity sequence of `table` past the largest value loaded
/// (and, for an `AUTOINCREMENT` table, past SQLite's high-water mark in
/// `sqlite_sequence`), so new rows never reuse an id. An empty table's
/// sequence starts at 1. Table and column names go in as parameters.
///
/// # Errors
///
/// SQLite or PostgreSQL errors.
pub fn reset_sequences(src: &Connection, tx: &Conn, table: &Table) -> Result<()> {
    let high_water: Option<i64> = if table.autoincrement {
        let has_sequence: bool = src
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master
                                 WHERE type = 'table' AND name = 'sqlite_sequence')",
                [],
                |r| r.get(0),
            )
            .map_err(sqlite)?;
        if has_sequence {
            src.query_row(
                "SELECT max(seq) FROM sqlite_sequence WHERE name = ?1 AND typeof(seq) = 'integer'",
                [table.name],
                |r| r.get(0),
            )
            .map_err(sqlite)?
        } else {
            None
        }
    } else {
        None
    };
    for column in table.identity {
        let loaded: Option<i64> = tx.query_row(
            &format!("SELECT max({}) FROM {}", ident(column)?, ident(table.name)?),
            [],
            |r| r.get(0),
        )?;
        let last = loaded.into_iter().chain(high_water).max();
        let (value, called) = match last {
            Some(v) if v >= 1 => (v, true),
            _ => (1, false),
        };
        let set: Option<i64> = tx
            .query_row(
                "SELECT setval(pg_get_serial_sequence(?1, ?2), ?3, ?4)",
                params![table.name, *column, value, called],
                |r| r.get(0),
            )
            .with_context(|| format!("cannot move the id sequence of table {}", table.name))?;
        anyhow::ensure!(
            set == Some(value),
            "table {}: column {column} has no id sequence",
            table.name
        );
    }
    Ok(())
}

/// Reads `table` back from PostgreSQL in key order and checks the count and
/// the digest against what [`copy_table`] read.
///
/// # Errors
///
/// A difference (named by table, with the counts), or database errors.
pub fn verify_table(tx: &wemailit_sql::Tx<'_>, table: &Table, copied: &TableCopy) -> Result<()> {
    let names = table
        .columns
        .iter()
        .map(|c| ident(c.name))
        .collect::<Result<Vec<_>>>()?;
    let sql = format!(
        "SELECT {} FROM {} ORDER BY {}",
        names.join(", "),
        ident(table.name)?,
        order_by(table, false)?
    );
    let mut digest = RowDigest::new();
    let mut rows = 0u64;
    tx.query_until(&sql, (), |row| {
        for (i, column) in table.columns.iter().enumerate() {
            let v = row.get_ref(i)?;
            // A flag reads back as BOOLEAN; the digest counts it as 0/1, as
            // it was read from SQLite.
            let v = match (column.kind, v) {
                (
                    Kind::Bool | Kind::Int,
                    ValueRef::Integer(_) | ValueRef::Bool(_) | ValueRef::Null,
                )
                | (Kind::Text, ValueRef::Text(_) | ValueRef::Null)
                | (Kind::Blob, ValueRef::Blob(_) | ValueRef::Null) => v,
                (_, other) => {
                    return Err(wemailit_sql::Error::Column {
                        index: i,
                        reason: format!("unexpected {} value", other.kind()),
                    })
                }
            };
            if let Err(e) = digest_value(&mut digest, v) {
                return Err(wemailit_sql::Error::Column {
                    index: i,
                    reason: e.to_string(),
                });
            }
        }
        rows += 1;
        Ok(ControlFlow::Continue(()))
    })
    .with_context(|| format!("cannot read table {} back from PostgreSQL", table.name))?;
    anyhow::ensure!(
        rows == copied.rows,
        "table {}: {} rows in the old database, {rows} in PostgreSQL after the copy",
        table.name,
        copied.rows
    );
    anyhow::ensure!(
        digest.finish() == copied.digest,
        "table {}: the rows in PostgreSQL differ from the old database after the copy",
        table.name
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The record of an import, and the rename
// ---------------------------------------------------------------------------

/// The `import_log` table: one row per imported file, written in the same
/// transaction as the rows, so "the schema holds an import of this file" and
/// "the rows are there" are one fact. It is made by the import, not by a
/// migration: a schema set up fresh has none.
const IMPORT_LOG: &str = "CREATE TABLE IF NOT EXISTS import_log (
    source TEXT PRIMARY KEY,
    source_bytes BIGINT NOT NULL,
    source_sha256 TEXT NOT NULL,
    legacy_version BIGINT NOT NULL,
    tables TEXT NOT NULL,
    renamed_to TEXT NOT NULL,
    finished_at BIGINT NOT NULL
)";

/// One finished import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRecord {
    /// The old file's name in the data directory (`server.db`).
    pub source: String,
    /// Its size.
    pub source_bytes: u64,
    /// SHA-256 of the file as imported, lowercase hex: a file found at the
    /// old name later is renamed only when it is still this one.
    pub source_sha256: String,
    /// Its SQLite schema version before the import's own migrations.
    pub legacy_version: i64,
    /// Rows per table, as JSON (`{"users": 3, ...}`).
    pub tables: String,
    /// The name (in the same directory) the file is renamed to.
    pub renamed_to: String,
    /// When the import committed, Unix seconds.
    pub finished_at: i64,
}

/// Creates `import_log` in the current schema if needed (inside the
/// import's transaction).
///
/// # Errors
///
/// Database errors.
pub fn ensure_import_log(tx: &Conn) -> Result<()> {
    tx.batch(IMPORT_LOG)?;
    Ok(())
}

/// Writes the record (inside the import's transaction, after
/// [`ensure_import_log`]).
///
/// # Errors
///
/// Database errors, or a record for the same source already there.
pub fn record_import(tx: &Conn, r: &ImportRecord) -> Result<()> {
    tx.execute(
        "INSERT INTO import_log (source, source_bytes, source_sha256, legacy_version, tables,
                                 renamed_to, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            r.source,
            i64::try_from(r.source_bytes).unwrap_or(i64::MAX),
            r.source_sha256,
            r.legacy_version,
            r.tables,
            r.renamed_to,
            r.finished_at
        ],
    )?;
    Ok(())
}

/// The record of an import of `source` in the connection's current schema,
/// if there is one (none when the schema has no `import_log`).
///
/// # Errors
///
/// Database errors.
pub fn import_record(conn: &Conn, source: &str) -> Result<Option<ImportRecord>> {
    let has_log: bool =
        conn.query_row("SELECT to_regclass('import_log') IS NOT NULL", [], |r| {
            r.get(0)
        })?;
    if !has_log {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT source, source_bytes, source_sha256, legacy_version, tables, renamed_to,
                    finished_at
               FROM import_log WHERE source = ?1",
            [source],
            |r| {
                Ok(ImportRecord {
                    source: r.get(0)?,
                    source_bytes: u64::try_from(r.get::<i64>(1)?).unwrap_or(0),
                    source_sha256: r.get(2)?,
                    legacy_version: r.get(3)?,
                    tables: r.get(4)?,
                    renamed_to: r.get(5)?,
                    finished_at: r.get(6)?,
                })
            },
        )
        .optional()?)
}

/// `YYYYMMDDTHHMMSSZ` for Unix seconds (UTC).
pub fn utc_stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The name an imported file gets: `server.db.imported-20261130T120000Z`.
pub fn imported_name(file_name: &str, at: i64) -> String {
    format!("{file_name}.imported-{}", utc_stamp(at))
}

/// What [`finish_renames`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameOutcome {
    /// The file (and its side files) now has its new name.
    Renamed,
    /// It was renamed before.
    AlreadyRenamed,
    /// A file is at the old name, but not the one imported: left alone.
    DifferentFile,
    /// Both the old and the new name are taken: left alone.
    TargetTaken,
    /// The rename failed (logged; tried again at the next start).
    Failed,
}

/// After the import committed: renames `<dir>/<source>` to
/// `<dir>/<renamed_to>`, then its side files (`-journal`, `-wal`, `-shm`) to
/// the same name plus their suffix. A file at the old name is renamed only
/// when it is still the imported one (same SHA-256), and nothing is ever
/// overwritten or deleted. On Unix the renamed files are made owner-only.
/// Safe to run again after a crash at any point.
///
/// # Errors
///
/// File errors (the caller logs them; the next start tries again).
pub fn finish_renames(dir: &Path, record: &ImportRecord) -> Result<RenameOutcome> {
    let main = dir.join(&record.source);
    let target = dir.join(&record.renamed_to);
    let mut outcome = RenameOutcome::AlreadyRenamed;
    if regular_file_at(&main)? {
        if file_sha256(&main)? != record.source_sha256 {
            return Ok(RenameOutcome::DifferentFile);
        }
        if std::fs::symlink_metadata(&target).is_ok() {
            return Ok(RenameOutcome::TargetTaken);
        }
        std::fs::rename(&main, &target)
            .with_context(|| format!("cannot rename {} to {}", main.display(), target.display()))?;
        owner_only(&target);
        outcome = RenameOutcome::Renamed;
    }
    // The main file is gone from its old name: its side files follow it.
    for suffix in SIDE_SUFFIXES {
        let side = dir.join(format!("{}{suffix}", record.source));
        let side_target = dir.join(format!("{}{suffix}", record.renamed_to));
        if regular_file_at(&side)? && std::fs::symlink_metadata(&side_target).is_err() {
            std::fs::rename(&side, &side_target).with_context(|| {
                format!(
                    "cannot rename {} to {}",
                    side.display(),
                    side_target.display()
                )
            })?;
            owner_only(&side_target);
            outcome = RenameOutcome::Renamed;
        }
    }
    Ok(outcome)
}

/// Makes a renamed file owner-only on Unix (it holds hashes and sealed
/// secrets); a failure is logged, not fatal.
fn owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.permissions().mode() & 0o077 != 0 => {
                let mode = m.permissions().mode() & 0o700;
                if let Err(e) =
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                {
                    tracing::warn!(
                        file = %path.display(),
                        "cannot make the renamed old database owner-only: {}",
                        e.kind()
                    );
                }
            }
            _ => {}
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_calendar_times() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_stamp(1_800_000_000), "20270115T080000Z");
        assert_eq!(utc_stamp(-1), "19691231T235959Z");
        assert_eq!(
            imported_name("server.db", 1_800_000_000),
            "server.db.imported-20270115T080000Z"
        );
    }

    #[test]
    fn identifiers_are_checked() {
        assert_eq!(ident("users").unwrap(), "\"users\"");
        assert!(ident("").is_err());
        assert!(ident("Users").is_err());
        assert!(ident("a\"b").is_err());
        assert!(ident("1a").is_err());
        assert!(ident("a b").is_err());
    }

    const T: Table = Table {
        name: "t",
        columns: &[
            Column::int("id"),
            Column::text("name"),
            Column::rowid("seq"),
        ],
        key: &["name"],
        identity: &["id"],
        autoincrement: false,
        replaces_on: Some("id"),
    };

    #[test]
    fn sql_is_built_from_the_description() {
        assert_eq!(
            insert_sql(&T, 2).unwrap(),
            "INSERT INTO \"t\" (\"id\", \"name\", \"seq\") VALUES (?1, ?2, ?3), (?4, ?5, ?6) \
             ON CONFLICT (\"id\") DO UPDATE SET \"name\" = EXCLUDED.\"name\", \
             \"seq\" = EXCLUDED.\"seq\""
        );
        assert_eq!(order_by(&T, true).unwrap(), "\"name\" COLLATE BINARY");
        assert_eq!(order_by(&T, false).unwrap(), "\"name\" COLLATE \"C\"");
    }

    #[test]
    fn values_are_checked_without_showing_them() {
        let id = Column::int("id");
        let flag = Column::flag("f");
        let text = Column::text("name");
        assert_eq!(
            convert(&T, &flag, 7, SqliteValue::Integer(1)).unwrap(),
            Value::Bool(true)
        );
        let e = convert(&T, &flag, 7, SqliteValue::Integer(2))
            .unwrap_err()
            .to_string();
        assert!(e.contains("row 7") && e.contains("column f"), "{e}");
        let e = convert(&T, &text, 9, SqliteValue::Text(b"secret\0value"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("NUL") && !e.contains("secret"), "{e}");
        let e = convert(&T, &text, 9, SqliteValue::Text(b"\xffsecret"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("UTF-8") && !e.contains("secret"), "{e}");
        let e = convert(&T, &id, 3, SqliteValue::Real(1.5))
            .unwrap_err()
            .to_string();
        assert!(e.contains("real number"), "{e}");
        assert_eq!(
            convert(&T, &text, 1, SqliteValue::Null).unwrap(),
            Value::Null
        );
        assert_eq!(
            convert(&T, &text, 1, SqliteValue::Text(b"")).unwrap(),
            Value::Text(String::new())
        );
    }
}
