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
//!   opened by SQLite and stays unchanged (opened without following links,
//!   refused when it has other names, bounded by [`Limits::file_bytes`]);
//!   [`open_copy`] opens that copy with SQLite's defensive settings, triggers
//!   and views off, tight SQLite limits and a time budget (a hot journal or a
//!   WAL is applied to the copy only);
//! - [`check_structure`]: before anything in the file runs, its schema is
//!   compared with what the old server's own migrations made: plain tables
//!   only, and exactly the indexes and triggers of that version (no views, no
//!   virtual tables, nothing else);
//! - [`check_source`]: every described table is a real table with exactly the
//!   described columns; [`check_value_sizes`]: no value above
//!   [`Limits::value_bytes`];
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
//! secrets. SQLite's own messages are never shown either ([`sqlite`]): they
//! can quote the file's schema (constraint names, CHECK expressions).

pub mod mail;
pub mod server;
pub mod start;

pub use start::{check_old_files, OldFile, StartOptions};

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use wemailit_sql::rusqlite::{self, types::ValueRef as SqliteValue, Connection, OpenFlags};
use wemailit_sql::{params, params_from_iter, Conn, OptionalExt, Value, ValueRef};

/// The side files SQLite may keep next to a database file. `-journal` and
/// `-wal` hold committed or half-written changes and are copied with the
/// file; `-shm` is only an index SQLite rebuilds, so it is renamed with the
/// file but not copied.
pub const SIDE_SUFFIXES: [&str; 3] = ["-journal", "-wal", "-shm"];

/// The side files copied with the database file (see [`SIDE_SUFFIXES`]).
const COPIED_SUFFIXES: [&str; 2] = ["-journal", "-wal"];

/// The scratch directory inside the data directory, for copies of old files.
pub const SCRATCH_DIR: &str = "import-tmp";

/// Bounds on what an old file may make the import do. The real files are
/// small (settings, people, sessions, the audit log); these only stop a
/// damaged or crafted file from filling the disk, the memory or the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The database file and its `-journal` / `-wal` together, in bytes.
    pub file_bytes: u64,
    /// One text or blob value, in bytes.
    pub value_bytes: usize,
    /// Wall-clock time SQLite may spend on the copy before the rows are read
    /// (opening it, applying a journal or WAL, the structure and damage
    /// checks, the old migrations, the column and size checks). Reading the
    /// rows afterwards is bounded by `file_bytes` instead: by then only plain
    /// tables remain, with triggers and views off.
    pub sqlite_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file_bytes: 1024 * 1024 * 1024,
            value_bytes: 16 * 1024 * 1024,
            sqlite_time: Duration::from_secs(120),
        }
    }
}

/// What a column holds, in both databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// SQLite `INTEGER`, PostgreSQL `BIGINT` (or any integer type).
    Int,
    /// SQLite `INTEGER` 0 or 1, PostgreSQL `BOOLEAN`.
    Bool,
    /// SQLite `INTEGER` 0 or 1, PostgreSQL `SMALLINT` 0 or 1 (the mail
    /// store's yes/no columns).
    IntFlag,
    /// UTF-8 text without U+0000 in both (see [`Fix`] for text that is
    /// changed on the way).
    Text,
    /// SQLite `BLOB`, PostgreSQL `BYTEA`.
    Blob,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Int => "an integer",
            Self::Bool | Self::IntFlag => "0 or 1",
            Self::Text => "text",
            Self::Blob => "bytes",
        }
    }
}

/// How a text value from SQLite is changed before it goes into PostgreSQL:
/// what the PostgreSQL store would have written for it (the mail store's
/// rules, from `wemailit_core::mail_import`). The digest of [`copy_table`]
/// is taken of the changed value, which [`verify_table`] reads back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Unchanged; text holding U+0000 is refused with its row.
    Keep,
    /// U+0000 replaced by U+FFFD.
    Nul,
    /// As [`Fix::Nul`], then `\u0000` escapes in JSON replaced too.
    Json,
    /// As [`Fix::Nul`], then cut to what a PostgreSQL index of the mail
    /// store keeps.
    Key,
    /// A JSON list of keys: as [`Fix::Json`], then each key cut as
    /// [`Fix::Key`].
    KeyList,
}

impl Fix {
    /// The changed text, or `None` when it stays as it is.
    fn apply(self, text: &str) -> Option<String> {
        use std::borrow::Cow;
        use wemailit_core::mail_import as m;
        let changed: Cow<'_, str> = match self {
            Self::Keep => return None,
            Self::Nul => m::clean_text(text),
            Self::Json => m::clean_json(text),
            Self::Key => match m::clean_text(text) {
                Cow::Borrowed(t) => Cow::Borrowed(m::index_key(t)),
                Cow::Owned(t) => Cow::Owned(m::index_key(&t).to_owned()),
            },
            Self::KeyList => m::index_key_list(text),
        };
        (changed != text).then(|| changed.into_owned())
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
    /// How a text value is changed on the way ([`Fix::Keep`] for others).
    pub fix: Fix,
    /// The most bytes one text or blob value may have; `None`: the import's
    /// [`Limits::value_bytes`].
    pub max_bytes: Option<usize>,
}

impl Column {
    const fn of(name: &'static str, kind: Kind) -> Self {
        Self {
            name,
            kind,
            from_rowid: false,
            fix: Fix::Keep,
            max_bytes: None,
        }
    }

    /// This column with its own size limit (see [`Column::max_bytes`]).
    #[must_use]
    pub const fn with_max_bytes(mut self, max: usize) -> Self {
        self.max_bytes = Some(max);
        self
    }

    /// An integer column.
    pub const fn int(name: &'static str) -> Self {
        Self::of(name, Kind::Int)
    }

    /// A flag: 0/1 in SQLite, `BOOLEAN` in PostgreSQL.
    pub const fn flag(name: &'static str) -> Self {
        Self::of(name, Kind::Bool)
    }

    /// A flag: 0/1 in SQLite, `SMALLINT` 0/1 in PostgreSQL.
    pub const fn int_flag(name: &'static str) -> Self {
        Self::of(name, Kind::IntFlag)
    }

    /// A text column.
    pub const fn text(name: &'static str) -> Self {
        Self::of(name, Kind::Text)
    }

    /// A text column changed on the way as `fix` says.
    pub const fn text_fixed(name: &'static str, fix: Fix) -> Self {
        Self {
            name,
            kind: Kind::Text,
            from_rowid: false,
            fix,
            max_bytes: None,
        }
    }

    /// A bytes column.
    pub const fn blob(name: &'static str) -> Self {
        Self::of(name, Kind::Blob)
    }

    /// An integer column in PostgreSQL filled from the SQLite `rowid`.
    pub const fn rowid(name: &'static str) -> Self {
        Self {
            name,
            kind: Kind::Int,
            from_rowid: true,
            fix: Fix::Keep,
            max_bytes: None,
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
    /// Columns that identify a row (the primary key; every column for a
    /// table without one). Documentation and tests only: rows are read in
    /// `rowid` order from SQLite and in any order from PostgreSQL, as the
    /// digest of [`copy_table`] and [`verify_table`] does not depend on the
    /// order (so no table is ever sorted in memory).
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

/// A SQLite error from reading an old file, rendered as a class and SQLite's
/// result code only. Never SQLite's message: for a failed constraint it is
/// the constraint's name or CHECK expression, and a trigger's `RAISE` text,
/// all taken from the file. Where a table, column or row is known, the
/// caller adds it as context.
// By value: it is passed to `map_err` everywhere.
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn sqlite(e: rusqlite::Error) -> anyhow::Error {
    use rusqlite::ErrorCode as E;
    match e {
        rusqlite::Error::SqliteFailure(f, _) => {
            let class = match f.code {
                E::ConstraintViolation => "a constraint of the old database failed",
                E::OperationInterrupted => {
                    "the time allowed for reading the old database ran out; a damaged or crafted \
                     file can make SQLite work without end"
                }
                E::TooBig => "the old database holds a value or statement larger than allowed",
                E::DatabaseCorrupt | E::NotADatabase => {
                    "the old database is damaged or not a SQLite database"
                }
                E::OutOfMemory => "out of memory while reading the old database",
                E::DiskFull => "the disk is full",
                E::CannotOpen | E::PermissionDenied | E::SystemIoFailure => {
                    "the copy of the old database cannot be read or written"
                }
                _ => "SQLite failed on the old database",
            };
            anyhow!("{class} (SQLite result code {})", f.extended_code)
        }
        rusqlite::Error::QueryReturnedNoRows => anyhow!("the old database returned no row"),
        rusqlite::Error::InvalidColumnType(..)
        | rusqlite::Error::FromSqlConversionFailure(..)
        | rusqlite::Error::IntegralValueOutOfRange(..)
        | rusqlite::Error::Utf8Error(..) => {
            anyhow!("the old database holds a value of an unexpected type")
        }
        _ => anyhow!("SQLite failed on the old database"),
    }
}

// ---------------------------------------------------------------------------
// Copying the old file
// ---------------------------------------------------------------------------

/// The names a copy of `file_name` can have in the scratch directory: the
/// copy, the side files copied with it and those SQLite makes next to it.
fn scratch_names(file_name: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(file_name.to_owned()).chain(
        SIDE_SUFFIXES
            .iter()
            .map(move |suffix| format!("{file_name}{suffix}")),
    )
}

/// Where one import keeps its scratch copies: a directory in the data
/// directory named `<prefix>-<run>`, new for every run (`<run>`: 16 random
/// hex digits), so two servers never use the same one, not even when they
/// import into different schemas from one data directory. `prefix` names the
/// import and its schema (`import-tmp-server-<schema>`,
/// `import-tmp-mail-<schema>`); `legacy` is the one fixed name earlier
/// versions used (`import-tmp`, `import-tmp-mail`), still swept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchName {
    /// The fixed name of earlier versions.
    pub legacy: &'static str,
    /// `<base>-<schema>`: every run's directory is `<prefix>-<run>`.
    pub prefix: String,
}

impl ScratchName {
    /// The scratch directories of the import `base` (`import-tmp-server`,
    /// `import-tmp-mail`) into `schema` (a checked schema name).
    pub fn new(legacy: &'static str, base: &str, schema: &str) -> Self {
        Self {
            legacy,
            prefix: format!("{base}-{schema}"),
        }
    }

    /// Whether `name` (an entry of the data directory) is one of these.
    fn matches(&self, name: &str) -> bool {
        name == self.legacy
            || name
                .strip_prefix(self.prefix.as_str())
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|run| run.len() == 16 && run.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

/// Removes every copy of `file_name` an import into this schema may have
/// left in its scratch directories (`name`: the copy and its `-journal`,
/// `-wal` and `-shm`, whoever made them), then each directory when it is
/// empty. Only these directories are touched: never the old file, its
/// renamed copy, or another schema's import. Run at every start, so a copy
/// left by a crash or a failed removal does not stay. Call it while holding
/// the schema's import lock, or when there is no old file (then nobody
/// imports into this schema from this data directory).
///
/// # Errors
///
/// When something at such a name is not a directory, or a copy cannot be
/// removed: the message names each path and what it holds.
pub fn sweep_scratch_in(data_dir: &Path, name: &ScratchName, file_name: &str) -> Result<()> {
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => bail!("cannot read {}: {}", data_dir.display(), e.kind()),
    };
    let mut failed = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read {}", data_dir.display()))?;
        let entry_name = entry.file_name();
        let Some(entry_name) = entry_name.to_str() else {
            continue;
        };
        if !name.matches(entry_name) {
            continue;
        }
        let dir = data_dir.join(entry_name);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => bail!(
                "{} is not a directory (a link or a file); WeMailIt keeps the import's scratch \
                 copies there. Move it away",
                dir.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => bail!("cannot check {}: {}", dir.display(), e.kind()),
        }
        for copy in scratch_names(file_name) {
            let path = dir.join(copy);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failed.push(format!("{} ({})", path.display(), e.kind())),
            }
        }
        // Only when empty: anything else in it is not ours to remove.
        if std::fs::remove_dir(&dir).is_err() && failed.is_empty() {
            tracing::warn!(
                dir = %dir.display(),
                "a scratch directory of an import holds files that are not the import's; \
                 WeMailIt leaves them. Move them away"
            );
        }
    }
    anyhow::ensure!(
        failed.is_empty(),
        "cannot remove {}: a copy of an old WeMailIt database ({file_name}) made by an import, \
         holding everything the old file holds ({}). Delete it by hand (WeMailIt tries again at \
         every start)",
        failed.join(", "),
        held_by(file_name)
    );
    Ok(())
}

/// What an old file holds, for messages about its copies.
fn held_by(file_name: &str) -> &'static str {
    if file_name == "mail.db" {
        "cached mail of every mailbox, contacts and calendars"
    } else {
        "password hashes, sealed mail passwords and authenticator secrets"
    }
}

/// A private directory in the data directory holding copies of old files.
/// The copies hold secrets (hashes and sealed values), so the directory is
/// made new by this import (owner-only on Unix; on Windows it has what the
/// data directory's permissions give), and every copy is removed when it
/// drops (they are this import's own copies; the old files themselves are
/// never removed).
#[derive(Debug)]
pub struct Scratch {
    dir: PathBuf,
    file_name: String,
}

impl Scratch {
    /// Removes what a crashed import into the same schema left (see
    /// [`sweep_scratch_in`]), then makes a directory of this run's own
    /// (`<prefix>-<run>`), new, so nobody else made it or can write in it.
    ///
    /// # Errors
    ///
    /// When a left-over copy cannot be removed, or the directory cannot be
    /// made (someone made one of that name meanwhile).
    pub fn create_in(data_dir: &Path, name: &ScratchName, file_name: &str) -> Result<Self> {
        sweep_scratch_in(data_dir, name, file_name)?;
        let run = hex(&crate::crypto::random_bytes::<8>()?);
        let dir = data_dir.join(format!("{}-{run}", name.prefix));
        let builder = std::fs::DirBuilder::new();
        // Only the owner may look inside (the mode is Unix only).
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        // Fails when anything (also a link) appeared at the name meanwhile.
        builder
            .create(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        Ok(Self {
            dir,
            file_name: file_name.to_owned(),
        })
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Removes every copy in this run's directory, then the directory (when
    /// empty). Close every SQLite connection to them first.
    ///
    /// # Errors
    ///
    /// When a copy cannot be removed.
    pub fn clean(&mut self) -> Result<()> {
        let mut failed = Vec::new();
        for copy in scratch_names(&self.file_name) {
            let path = self.dir.join(copy);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failed.push(format!("{} ({})", path.display(), e.kind())),
            }
        }
        let _ = std::fs::remove_dir(&self.dir);
        anyhow::ensure!(
            failed.is_empty(),
            "cannot remove {}: a copy of an old WeMailIt database ({}) made by an import, \
             holding everything the old file holds ({}). Delete it by hand (WeMailIt tries \
             again at every start)",
            failed.join(", "),
            self.file_name,
            held_by(&self.file_name)
        );
        Ok(())
    }

    /// A new owner-only file in the directory.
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

/// Which file an open handle is: device and inode on Unix, volume serial
/// number and file index on Windows.
type FileId = (u64, u64);

/// A file opened for reading without following a link at its name.
struct Opened {
    file: std::fs::File,
    len: u64,
    modified: Option<std::time::SystemTime>,
    id: FileId,
    links: u64,
}

/// Opens `path` read-only without following a link (Unix: `O_NOFOLLOW`, and
/// `O_NONBLOCK` so a FIFO cannot block; Windows: the reparse point itself is
/// opened), then checks on the handle that it is a regular file. Everything
/// else about the file is read from the handle, not the name.
fn open_no_follow(path: &Path) -> Result<Opened> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// `FILE_FLAG_OPEN_REPARSE_POINT`: open a link, not what it points at.
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    let file = options.open(path).with_context(|| {
        format!(
            "cannot open {} (WeMailIt does not follow links here)",
            path.display()
        )
    })?;
    let m = file
        .metadata()
        .with_context(|| format!("cannot read {}", path.display()))?;
    anyhow::ensure!(
        m.is_file(),
        "{} is not a regular file (a link, a directory or a device); WeMailIt does not follow \
         links here. Put the file itself there, or move it away",
        path.display()
    );
    #[cfg(unix)]
    let (id, links) = {
        use std::os::unix::fs::MetadataExt as _;
        ((m.dev(), m.ino()), m.nlink())
    };
    #[cfg(windows)]
    let (id, links) = {
        let info = winapi_util::file::information(&file)
            .with_context(|| format!("cannot read {}", path.display()))?;
        (
            (info.volume_serial_number(), info.file_index()),
            info.number_of_links(),
        )
    };
    #[cfg(not(any(unix, windows)))]
    let (id, links) = ((0, 0), 1);
    Ok(Opened {
        len: m.len(),
        modified: m.modified().ok(),
        id,
        links,
        file,
    })
}

/// Size, modification time and identity of the regular file at `path`, to
/// tell whether it changed or was replaced while read (`None` when nothing
/// is there). A file with other names (hard links) is refused: another name
/// could be another program's database, and a change through it would not
/// show at this name.
fn stamp(path: &Path) -> Result<Option<(u64, Option<std::time::SystemTime>, FileId)>> {
    if !regular_file_at(path)? {
        return Ok(None);
    }
    let opened = open_no_follow(path)?;
    anyhow::ensure!(
        opened.links == 1,
        "{} has {} names (hard links); WeMailIt imports only a file with one name. Copy it to a \
         new file under that name and start again",
        path.display(),
        opened.links
    );
    Ok(Some((opened.len, opened.modified, opened.id)))
}

/// Copies one regular file into `to`, returning its size and SHA-256. The
/// file is opened without following links and must be the file `expected`
/// identifies (the one that was looked at, not one swapped in meanwhile); at
/// most `len + 1` bytes are read, so a file that keeps growing is noticed as
/// changed instead of filling the disk.
fn copy_one(
    from: &Path,
    expected: FileId,
    len: u64,
    to: &mut std::fs::File,
) -> Result<(u64, String)> {
    let opened = open_no_follow(from)?;
    anyhow::ensure!(
        opened.id == expected,
        "{} was replaced while it was being read",
        from.display()
    );
    let mut file = opened.file.take(len.saturating_add(1));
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

/// SHA-256 of a regular file (opened without following a link), lowercase
/// hex.
///
/// # Errors
///
/// When the file cannot be read or is not a regular file.
pub fn file_sha256(path: &Path) -> Result<String> {
    let mut file = open_no_follow(path)?.file;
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
/// File errors, a file that is not a regular file or has other names, files
/// larger together than `limits.file_bytes`, or a change during the copy.
pub fn copy_file_set(
    data_dir: &Path,
    file_name: &str,
    scratch: &mut Scratch,
    limits: &Limits,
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
    let total = before_sides
        .iter()
        .flatten()
        .fold(before_main.0, |sum, side| sum.saturating_add(side.0));
    anyhow::ensure!(
        total <= limits.file_bytes,
        "{} (with its -journal and -wal files) is {total} bytes, more than the {} bytes an old \
         {} can be; it is not one, or it is damaged. Move it away to start without it",
        main.display(),
        limits.file_bytes,
        if file_name == "mail.db" {
            "mail store"
        } else {
            "server database"
        }
    );
    let needed = space_needed(total);
    let free = free_bytes(data_dir);
    tracing::info!(
        bytes = total,
        needed,
        free = free.map_or_else(|| "unknown".to_owned(), |f| f.to_string()),
        "copying the old file into the data directory"
    );
    check_free_space(data_dir, needed, free)?;

    let (copy, mut out) = scratch.create_file(file_name)?;
    let (bytes, sha256) = copy_one(&main, before_main.2, before_main.0, &mut out)?;
    drop(out);
    for ((name, path), before) in sides.iter().zip(&before_sides) {
        if let Some((len, _, id)) = before {
            let (_, mut out) = scratch.create_file(name)?;
            copy_one(path, *id, *len, &mut out)?;
        }
    }

    // Before SQLite ever opens the copy (and so plays a hot journal back).
    let journal = scratch.dir().join(format!("{file_name}-journal"));
    if before_sides[0].is_some() {
        refuse_super_journal(&journal, &data_dir.join(format!("{file_name}-journal")))?;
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

/// Checks that this session (`conn`) still holds the session advisory lock
/// `key` (the import lock, taken before the copy): a cheap query, run after
/// each long step and right before the import's transaction. The session
/// sits idle while SQLite works on the copy; if the connection was lost, the
/// lock went with it and another server may be importing meanwhile.
///
/// # Errors
///
/// The lock is not held, or the connection is gone: a plain message saying
/// nothing was imported.
pub fn check_lock_held(conn: &Conn, key: i64, what: &str) -> Result<()> {
    let bits = key.cast_unsigned();
    // pg_locks shows a bigint key as two oids: the high and the low 32 bits.
    let (high, low) = (
        (bits >> 32).cast_signed(),
        (bits & 0xffff_ffff).cast_signed(),
    );
    let held: Option<bool> = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pg_locks
                             WHERE locktype = 'advisory' AND pid = pg_backend_pid() AND granted
                               AND objsubid = 1 AND classid::bigint = ?1 AND objid::bigint = ?2)",
            params![high, low],
            |r| r.get(0),
        )
        .ok();
    anyhow::ensure!(
        held == Some(true),
        "the connection to PostgreSQL that holds the import lock of {what} was lost (or the lock \
         was released) while the file was being copied and checked; nothing was imported and \
         nothing was changed. Another WeMailIt server may be importing it now. Start again; if \
         this repeats, check what closes idle database connections between this server and \
         PostgreSQL (a firewall, a pooler, a timeout set on the database role)"
    );
    Ok(())
}

/// Bytes the data directory must have free before an import copies an old
/// file set of `total` bytes: the copy itself, as much again for what SQLite
/// writes next to it while the old migrations run (a version 1 file has
/// every table rebuilt), and 64 MiB to spare.
pub fn space_needed(total: u64) -> u64 {
    total.saturating_mul(2).saturating_add(64 * 1024 * 1024)
}

/// Free bytes on the file system of `dir` for this process, where the
/// platform tells it without unsafe code (Unix: `statvfs`); `None` elsewhere
/// (Windows), where the import then goes ahead and a full disk fails it
/// cleanly.
fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(dir).ok()?;
        Some(s.f_bavail.saturating_mul(s.f_frsize))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Refuses an import that needs `needed` bytes in `dir` when only `free`
/// are there (`None`: not known, nothing refused).
///
/// # Errors
///
/// As described: the message names both sizes.
pub fn check_free_space(dir: &Path, needed: u64, free: Option<u64>) -> Result<()> {
    if let Some(free) = free {
        anyhow::ensure!(
            free >= needed,
            "the data directory {} has {} free, but importing the old file needs about {} there \
             (a copy of it and room for SQLite's work on that copy). Free \
             some space (or move the data directory to a larger disk) and start again; the \
             database's disk needs room for the imported data too",
            dir.display(),
            human_bytes(free),
            human_bytes(needed)
        );
    }
    Ok(())
}

/// A size for messages: whole MiB (or GiB above 10 GiB).
fn human_bytes(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= 10 * 1024 * MIB {
        format!("{} GiB", bytes / (1024 * MIB))
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

/// SQLite's journal magic: the first 8 bytes of a rollback journal, and its
/// last 8 when the journal names a super-journal.
const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// Refuses a rollback journal (`copy`, the copy of `original`) that ends with
/// the name of a "super-journal": the trailer SQLite writes for a transaction
/// over several attached databases (the name, its 4-byte length, a 4-byte
/// checksum, then the magic). Playing such a journal back, SQLite opens the
/// named file, an absolute path anywhere, and deletes it. The bundled SQLite
/// (3.54) does so only when the name has a super-journal's shape and the
/// file lists this database's journal (`tests/import.rs`,
/// `sqlite_deletes_the_file_a_hot_journal_names`), so it cannot be made to
/// delete an arbitrary file; the journal is refused anyway, as other SQLite
/// versions checked less. WeMailIt never attached a database, so its
/// journals never end this way.
fn refuse_super_journal(copy: &Path, original: &Path) -> Result<()> {
    use std::io::{Seek as _, SeekFrom};
    let mut f = std::fs::File::open(copy).context("cannot read the import's copy")?;
    let len = f.metadata().context("cannot read the import's copy")?.len();
    if len < 16 {
        return Ok(());
    }
    let mut tail = [0u8; 16];
    f.seek(SeekFrom::Start(len - 16))
        .and_then(|_| f.read_exact(&mut tail))
        .context("cannot read the import's copy")?;
    let name_len = u32::from_be_bytes([tail[0], tail[1], tail[2], tail[3]]);
    anyhow::ensure!(
        tail[8..] != JOURNAL_MAGIC || name_len == 0,
        "{} (a rollback journal of the old database) names another file that SQLite would delete \
         when it plays the journal back (a super-journal). WeMailIt never wrote such a journal: \
         the file set was changed or made by another program. Nothing was read from it. Move \
         the database and its -journal file out of the data directory and start again, or \
         restore them from a backup",
        original.display()
    );
    Ok(())
}

/// The wall-clock budget of SQLite's work on a copy: SQLite's progress
/// handler interrupts the statement running once it is spent (the statement
/// then fails with SQLite's "interrupted", see [`sqlite`]).
#[derive(Debug, Clone)]
pub struct Budget(Arc<Mutex<Option<Instant>>>);

impl Budget {
    /// Allows `time` from now on.
    pub fn arm(&self, time: Duration) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now() + time);
    }

    /// No limit (reading plain tables, bounded by the file's size).
    pub fn disarm(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn spent(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

/// SQLite virtual machine steps between two looks at the [`Budget`].
const PROGRESS_STEPS: i32 = 10_000;

/// Opens the copy made by [`copy_file_set`] read-write (SQLite applies a hot
/// journal or a WAL to the copy here), before anything in it is read:
///
/// - SQLite's defensive mode on, the file's own schema untrusted (functions
///   with side effects cannot run from it), triggers and views off (nothing
///   the old migrations do needs a trigger to fire; `CREATE TRIGGER` and
///   `DROP TRIGGER` still work);
/// - SQLite's limits low: values (`limits.value_bytes` and 32 MiB), statements,
///   expressions, compound selects, `LIKE` patterns, trigger depth, no
///   attached databases;
/// - temporary data in memory only (never a temporary file outside the
///   owner-only scratch directory), no memory-mapped reads, cell sizes
///   checked;
/// - a progress handler that interrupts SQLite once the returned [`Budget`]
///   is spent; it is armed here with `limits.sqlite_time`.
///
/// Nothing from the file has run yet when this returns: call
/// [`check_structure`] next, then [`quick_check`].
///
/// # Errors
///
/// SQLite errors.
pub fn open_copy(path: &Path, limits: &Limits) -> Result<(Connection, Budget)> {
    use rusqlite::config::DbConfig;
    use rusqlite::limits::Limit;
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sqlite)
    .context("cannot open the copy of the old database")?;
    for (setting, on) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, false),
    ] {
        let set = conn.set_db_config(setting, on).map_err(sqlite)?;
        anyhow::ensure!(set == on, "SQLite refused a safety setting ({setting:?})");
    }
    // The largest value allowed (every column's limit is at most this), and
    // room for the rest of its row: a row is one SQLite value too.
    let value =
        i32::try_from(limits.value_bytes.saturating_add(32 * 1024 * 1024)).unwrap_or(i32::MAX);
    for (limit, max) in [
        (Limit::SQLITE_LIMIT_LENGTH, value),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 1024 * 1024),
        (Limit::SQLITE_LIMIT_COLUMN, 200),
        (Limit::SQLITE_LIMIT_EXPR_DEPTH, 100),
        (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 10),
        (Limit::SQLITE_LIMIT_VDBE_OP, 50_000),
        (Limit::SQLITE_LIMIT_FUNCTION_ARG, 16),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH, 100),
        (Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 1),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
    ] {
        conn.set_limit(limit, max).map_err(sqlite)?;
    }
    conn.execute_batch(
        "PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = 0;
         PRAGMA cell_size_check = ON;",
    )
    .map_err(sqlite)
    .context("cannot set up the copy of the old database")?;
    let budget = Budget(Arc::new(Mutex::new(None)));
    budget.arm(limits.sqlite_time);
    let watched = budget.clone();
    conn.progress_handler(PROGRESS_STEPS, Some(move || watched.spent()))
        .map_err(sqlite)?;
    Ok((conn, budget))
}

/// SQLite's quick check of the copy (after [`check_structure`]: it evaluates
/// the tables' CHECK constraints).
///
/// # Errors
///
/// A damaged file.
pub fn quick_check(src: &Connection) -> Result<()> {
    let check: String = src
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(sqlite)
        .context("the old database cannot be read; it is damaged or not a SQLite database")?;
    anyhow::ensure!(
        check == "ok",
        "the old database is damaged (SQLite's quick check failed)"
    );
    Ok(())
}

/// SQLite's quick check of each of `tables` only (`PRAGMA
/// quick_check(<table>)`): their pages and indexes, never another object of
/// the file. A whole-file check would also open and check every virtual
/// table (the mail store's FTS5 search index, which the import never reads:
/// its module would run on the file's data, and an index out of step would
/// refuse a file whose tables are fine).
///
/// # Errors
///
/// A damaged table.
pub fn quick_check_tables(src: &Connection, tables: &[Table]) -> Result<()> {
    for table in tables {
        let check: String = src
            .query_row(
                &format!("PRAGMA quick_check({})", ident(table.name)?),
                [],
                |r| r.get(0),
            )
            .map_err(sqlite)
            .with_context(|| {
                format!(
                    "table {} of the old database cannot be read; it is damaged",
                    table.name
                )
            })?;
        anyhow::ensure!(
            check == "ok",
            "table {} of the old database is damaged (SQLite's quick check failed)",
            table.name
        );
    }
    Ok(())
}

/// One entry of a SQLite schema (`sqlite_master`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaEntry {
    /// `table`, `index`, `trigger` or `view`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// The table it belongs to.
    pub table: String,
    /// Its `CREATE` statement (none for SQLite's own indexes).
    pub sql: Option<String>,
}

/// The schema of `conn` (`sqlite_master`), in its order.
///
/// # Errors
///
/// SQLite errors.
pub fn schema_of(conn: &Connection) -> Result<Vec<SchemaEntry>> {
    Ok(schema_rows(conn)?.into_iter().map(|(e, _)| e).collect())
}

fn schema_rows(conn: &Connection) -> Result<Vec<(SchemaEntry, i64)>> {
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql, rootpage FROM sqlite_master ORDER BY rowid")
        .map_err(sqlite)
        .context("cannot read the schema of the old database")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                SchemaEntry {
                    kind: r.get(0)?,
                    name: r.get(1)?,
                    table: r.get(2)?,
                    sql: r.get(3)?,
                },
                r.get::<_, Option<i64>>(4)?.unwrap_or(0),
            ))
        })
        .map_err(sqlite)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sqlite)
        .context("cannot read the schema of the old database")?;
    Ok(rows)
}

/// Whether `sql` starts with the words `words` (any case, any spacing).
fn starts_with_words(sql: &str, words: &[&str]) -> bool {
    let mut tokens = sql.split_ascii_whitespace();
    words
        .iter()
        .all(|w| tokens.next().is_some_and(|t| t.eq_ignore_ascii_case(w)))
}

/// Compares the file's schema with `reference`, the schema the old server's
/// own migrations made at the file's version, before anything in the file
/// runs (with views and triggers off, see [`open_copy`], this is what keeps
/// the file's SQL from running at all):
///
/// - tables: plain tables only (no virtual table, which would run that
///   module's code on the file's data); a table the old server did not make
///   is allowed (counted, never read) unless its name is one of SQLite's own;
///   the old server's tables have no generated or hidden columns;
/// - indexes and triggers: exactly the old server's, same name, table and
///   SQL text (SQLite's own unique indexes have no text and are allowed);
/// - no views, nothing else.
///
/// Names from the file are never shown: an object is named only when its
/// name is one the old server used. Returns how many unknown tables there
/// are.
///
/// # Errors
///
/// Anything else in the schema.
pub fn check_structure(src: &Connection, reference: &[SchemaEntry]) -> Result<usize> {
    check_structure_with(src, reference, &|_| false)
}

/// [`check_structure`], where the objects whose name `special` accepts may
/// also be a virtual table or a view, when they are exactly the reference's
/// (same kind, name, table and SQL text): the mail store's SQLite search
/// index (an FTS5 table and its source view), which the import never reads
/// (with views off, the view cannot run; the FTS5 table is never queried, so
/// its module never runs on the file's data). Their tables are not checked
/// for hidden columns (that would open the FTS5 table).
///
/// # Errors
///
/// As [`check_structure`].
#[allow(clippy::too_many_lines)] // one pass over the schema, each kind in turn
pub fn check_structure_with(
    src: &Connection,
    reference: &[SchemaEntry],
    special: &dyn Fn(&str) -> bool,
) -> Result<usize> {
    let known = |name: &str| reference.iter().any(|e| e.name == name);
    let shown = |e: &SchemaEntry| {
        if known(&e.name) {
            format!("{} {}", e.kind, e.name)
        } else {
            format!("a {} WeMailIt never made", e.kind)
        }
    };
    let rows = schema_rows(src)?;
    let mut unknown = 0;
    for (entry, rootpage) in &rows {
        if special(&entry.name) && matches!(entry.kind.as_str(), "table" | "view") {
            let virtual_or_view = entry.kind == "view"
                || *rootpage == 0
                || !entry
                    .sql
                    .as_deref()
                    .is_some_and(|sql| starts_with_words(sql, &["CREATE", "TABLE"]));
            if virtual_or_view {
                anyhow::ensure!(
                    reference.contains(entry),
                    "the old database holds {} that differs from what an old WeMailIt made; the \
                     file is crafted or damaged",
                    shown(entry)
                );
                continue;
            }
        }
        match entry.kind.as_str() {
            "table" => {
                let plain = *rootpage > 0
                    && entry
                        .sql
                        .as_deref()
                        .is_some_and(|sql| starts_with_words(sql, &["CREATE", "TABLE"]));
                anyhow::ensure!(
                    plain,
                    "the old database holds a virtual table ({}); an old server never made one, \
                     so the file is crafted or damaged",
                    if known(&entry.name) {
                        entry.name.as_str()
                    } else {
                        "not one of WeMailIt's"
                    }
                );
                let ours = reference
                    .iter()
                    .any(|r| r.kind == "table" && r.name == entry.name);
                if ours {
                    // The search index's own tables (FTS5's shadow tables):
                    // exactly as SQLite made them for the engine, as the
                    // virtual table itself.
                    anyhow::ensure!(
                        !special(&entry.name) || reference.contains(entry),
                        "the old database holds {} that differs from what an old WeMailIt made; \
                         the file is crafted or damaged",
                        shown(entry)
                    );
                    continue;
                }
                anyhow::ensure!(
                    !entry.name.to_ascii_lowercase().starts_with("sqlite_"),
                    "the old database holds one of SQLite's own tables that an old server never \
                     made; the file is crafted or damaged"
                );
                unknown += 1;
            }
            "index" if entry.sql.is_none() => {
                // SQLite's own index for a UNIQUE or PRIMARY KEY constraint.
                let tables_ok = rows
                    .iter()
                    .any(|(t, _)| t.kind == "table" && t.name == entry.table);
                anyhow::ensure!(
                    entry.name.starts_with("sqlite_autoindex_") && tables_ok,
                    "the old database holds {}; the file is crafted or damaged",
                    shown(entry)
                );
            }
            "index" | "trigger" => {
                anyhow::ensure!(
                    reference.contains(entry),
                    "the old database holds {} that differs from what an old WeMailIt server \
                     made; the file is crafted or damaged",
                    shown(entry)
                );
            }
            "view" => {
                bail!(
                "the old database holds a view ({}); an old server never made one, so the file \
                 is crafted or damaged",
                if known(&entry.name) { entry.name.as_str() } else { "not one of WeMailIt's" }
            )
            }
            _ => bail!("the old database's schema holds an unknown kind of entry"),
        }
    }
    // The old server's tables: no generated or hidden columns (which
    // `pragma_table_info`, used by `check_source`, does not list).
    for entry in reference
        .iter()
        .filter(|e| e.kind == "table" && !special(&e.name))
    {
        if !rows
            .iter()
            .any(|(t, _)| t.kind == "table" && t.name == entry.name)
        {
            continue;
        }
        let hidden: i64 = src
            .query_row(
                "SELECT count(*) FROM pragma_table_xinfo(?1) WHERE hidden <> 0",
                [&entry.name],
                |r| r.get(0),
            )
            .map_err(sqlite)?;
        anyhow::ensure!(
            hidden == 0,
            "table {} of the old database has generated or hidden columns an old server never \
             made; the file is crafted or damaged",
            entry.name
        );
    }
    Ok(unknown)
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
        // A real table: not a view, and not a virtual table (root page 0).
        let plain: Option<bool> = src
            .query_row(
                "SELECT type = 'table' AND rootpage > 0 FROM sqlite_master
                  WHERE type IN ('table', 'view') AND name = ?1",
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
            plain == Some(true),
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

/// Checks that no text or blob value of the described tables is larger than
/// its column's limit ([`Column::max_bytes`], else `max` bytes), before any
/// row is read (`octet_length` reads a value's size from the record header,
/// not the value). The error names the table, the column and the row's
/// `rowid`.
///
/// # Errors
///
/// A value that is too large, or SQLite errors.
pub fn check_value_sizes(src: &Connection, tables: &[Table], max: usize) -> Result<()> {
    let limit_of =
        |c: &Column| i64::try_from(c.max_bytes.unwrap_or(max).min(max)).unwrap_or(i64::MAX);
    for table in tables {
        let sized: Vec<&Column> = table
            .sqlite_columns()
            .filter(|c| matches!(c.kind, Kind::Text | Kind::Blob))
            .collect();
        if sized.is_empty() {
            continue;
        }
        let lengths = sized
            .iter()
            .map(|c| ident(c.name).map(|q| format!("octet_length({q})")))
            .collect::<Result<Vec<_>>>()?;
        let sql = format!(
            "SELECT rowid, {} FROM {} WHERE {} ORDER BY rowid LIMIT 1",
            lengths.join(", "),
            ident(table.name)?,
            lengths
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{l} > ?{}", i + 1))
                .collect::<Vec<_>>()
                .join(" OR ")
        );
        let limits: Vec<i64> = sized.iter().map(|c| limit_of(c)).collect();
        let found: Option<(i64, Vec<Option<i64>>)> = src
            .query_row(&sql, rusqlite::params_from_iter(&limits), |r| {
                let lengths = (1..=sized.len())
                    .map(|i| r.get::<_, Option<i64>>(i))
                    .collect::<rusqlite::Result<_>>()?;
                Ok((r.get(0)?, lengths))
            })
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })
            .map_err(sqlite)
            .with_context(|| format!("cannot check the sizes in table {}", table.name))?;
        if let Some((rowid, lengths)) = found {
            let (column, len, limit) = sized
                .iter()
                .zip(&lengths)
                .zip(&limits)
                .find(|((_, l), limit)| l.is_some_and(|l| l > **limit))
                .map_or((sized[0].name, 0, limits[0]), |((c, l), limit)| {
                    (c.name, l.unwrap_or(0), *limit)
                });
            bail!(
                "table {}, row {rowid} (SQLite rowid), column {column}: holds {len} bytes, more \
                 than the {limit} bytes a value of that column of an old WeMailIt database can \
                 have; the file is damaged or crafted",
                table.name
            );
        }
    }
    Ok(())
}

/// The largest id an old file may hold in an identity column (or as the
/// `rowid` of a `seq` column, or as SQLite's `AUTOINCREMENT` high-water
/// mark): 2^62. Beyond it the PostgreSQL sequence would be at or near its
/// end after the import, and no new row could be stored. A real store never
/// gets there (one id per message, contact or event).
pub const MAX_IMPORTED_ID: i64 = 1 << 62;

/// Refuses an old file with an id above [`MAX_IMPORTED_ID`] in an identity
/// column, a `rowid` that fills a `seq` column, or SQLite's high-water mark
/// of an `AUTOINCREMENT` table. Names the table and the row, never a value.
///
/// # Errors
///
/// As described, or SQLite errors.
pub fn check_id_range(src: &Connection, tables: &[Table]) -> Result<()> {
    let refuse = |table: &str, what: &str, rowid: Option<i64>| {
        anyhow!(
            "table {table}{}: {what} is above {MAX_IMPORTED_ID} (2^62); after the import no new \
             row could be stored in that table. An old WeMailIt never handed out such ids: the \
             file is damaged or crafted",
            rowid.map_or_else(String::new, |r| format!(", row {r} (SQLite rowid)"))
        )
    };
    for table in tables {
        let ids: Vec<&Column> = table
            .columns
            .iter()
            .filter(|c| c.from_rowid || table.identity.contains(&c.name))
            .collect();
        for column in ids {
            let source = if column.from_rowid {
                "rowid".to_owned()
            } else {
                ident(column.name)?
            };
            let found: Option<i64> = src
                .query_row(
                    &format!(
                        "SELECT max(rowid) FROM (SELECT rowid FROM {} WHERE {source} > ?1 \
                         AND typeof({source}) = 'integer' LIMIT 1)",
                        ident(table.name)?
                    ),
                    [MAX_IMPORTED_ID],
                    |r| r.get(0),
                )
                .map_err(sqlite)?;
            if let Some(rowid) = found {
                return Err(refuse(
                    table.name,
                    &format!("the id in column {}", column.name),
                    Some(rowid),
                ));
            }
        }
        if table.autoincrement && has_sqlite_sequence(src)? {
            let high: Option<i64> = src
                .query_row(
                    "SELECT max(seq) FROM sqlite_sequence WHERE name = ?1 AND typeof(seq) = 'integer'",
                    [table.name],
                    |r| r.get(0),
                )
                .map_err(sqlite)?;
            if high.is_some_and(|h| h > MAX_IMPORTED_ID) {
                return Err(refuse(
                    table.name,
                    "SQLite's AUTOINCREMENT high-water mark",
                    None,
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Copying rows
// ---------------------------------------------------------------------------

/// Most rows in one `INSERT` (fewer for wide tables: PostgreSQL takes at most
/// 65535 parameters per statement).
const BATCH_ROWS: usize = 200;
/// Bytes of values from which a batch is sent early (large blobs). Checked
/// after each row, so a batch can pass it by one row (at most
/// [`Limits::value_bytes`] per value).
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
}

/// A digest of a set of rows, in any order: each row's SHA-256 (every value
/// as a kind tag, then its length and bytes; integers and flags as 8
/// big-endian bytes, a flag as 0 or 1) added up in four 64-bit lanes
/// (wrapping), so two sides that hold the same rows (counted with their
/// repeats) get the same digest whatever order they read them in. The same
/// encoding on both sides. Reading in any order means no side sorts a table
/// (a large table sorted in memory, or on a temporary file), and it does not
/// matter where a [`Fix`] changes a key's order.
///
/// A self-check, not a defence: a sum of hashes is not collision-resistant
/// against rows chosen for it. It compares what the import wrote with what
/// PostgreSQL gives back (a lost row, a value changed on the way), and
/// nobody gains from making the two agree on different rows.
struct RowDigest {
    sum: [u64; 4],
    row: ring::digest::Context,
}

impl RowDigest {
    fn new() -> Self {
        Self {
            sum: [0; 4],
            row: ring::digest::Context::new(&ring::digest::SHA256),
        }
    }

    fn null(&mut self) {
        self.row.update(&[0]);
    }

    fn int(&mut self, i: i64) {
        self.row.update(&[1]);
        self.row.update(&i.to_be_bytes());
    }

    fn bytes(&mut self, tag: u8, b: &[u8]) {
        self.row.update(&[tag]);
        self.row.update(&(b.len() as u64).to_be_bytes());
        self.row.update(b);
    }

    /// Ends the current row and adds it to the sum.
    fn end_row(&mut self) {
        let row = std::mem::replace(
            &mut self.row,
            ring::digest::Context::new(&ring::digest::SHA256),
        )
        .finish();
        let (chunks, _) = row.as_ref().as_chunks::<8>();
        for (lane, chunk) in self.sum.iter_mut().zip(chunks) {
            *lane = lane.wrapping_add(u64::from_be_bytes(*chunk));
        }
    }

    fn finish(self) -> String {
        let mut bytes = Vec::with_capacity(32);
        for lane in self.sum {
            bytes.extend_from_slice(&lane.to_be_bytes());
        }
        hex(&bytes)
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
        (Kind::Int, SqliteValue::Integer(i))
        | (Kind::IntFlag, SqliteValue::Integer(i @ (0 | 1))) => Value::Integer(i),
        (Kind::Bool, SqliteValue::Integer(0)) => Value::Bool(false),
        (Kind::Bool, SqliteValue::Integer(1)) => Value::Bool(true),
        (Kind::Bool | Kind::IntFlag, SqliteValue::Integer(_)) => {
            return Err(fail(
                "holds a number other than 0 or 1 where a yes/no flag belongs",
            ))
        }
        (Kind::Text, SqliteValue::Text(b)) => {
            let s = std::str::from_utf8(b).map_err(|_| {
                fail("holds text that is not valid UTF-8; the old file looks damaged")
            })?;
            if let Some(fixed) = column.fix.apply(s) {
                if fixed.contains('\0') {
                    return Err(fail(
                        "holds text with a NUL character (U+0000) that could not be replaced",
                    ));
                }
                return Ok(Value::Text(fixed));
            }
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

/// Says at least every `every` that a long import is still working (which
/// step, which table, how many rows so far; never a value), from a thread of
/// its own, so a start that takes minutes never looks hung, also while
/// PostgreSQL runs one long statement (an index over many rows). Stops when
/// dropped.
pub struct Heartbeat {
    state: Arc<Mutex<Pulse>>,
    rows: Arc<std::sync::atomic::AtomicU64>,
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Pulse {
    step: &'static str,
    table: &'static str,
}

impl Heartbeat {
    /// Starts the thread; `what` names the import in each line.
    pub fn start(what: &'static str, every: Duration) -> Self {
        let state = Arc::new(Mutex::new(Pulse {
            step: "starting",
            table: "",
        }));
        let rows = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (halt, halted) = std::sync::mpsc::channel::<()>();
        let (s, r) = (state.clone(), rows.clone());
        let started = Instant::now();
        let thread = std::thread::Builder::new()
            .name("import-heartbeat".into())
            .spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    halted.recv_timeout(every)
                {
                    let (step, table) = {
                        let p = s.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        (p.step, p.table)
                    };
                    let rows = r.load(std::sync::atomic::Ordering::Relaxed);
                    let minutes = started.elapsed().as_secs() / 60;
                    if table.is_empty() {
                        tracing::info!(
                            step,
                            minutes,
                            "still importing {what}; the server starts when it is done"
                        );
                    } else {
                        tracing::info!(
                            step,
                            table,
                            rows,
                            minutes,
                            "still importing {what}; the server starts when it is done"
                        );
                    }
                }
            })
            .ok();
        Self {
            state,
            rows,
            stop: Some(halt),
            thread,
        }
    }

    /// The step now running (no table).
    pub fn step(&self, step: &'static str) {
        self.set(step, "");
    }

    /// The step now running, on `table` (its row count starts at 0).
    pub fn table(&self, step: &'static str, table: &'static str) {
        self.set(step, table);
    }

    fn set(&self, step: &'static str, table: &'static str) {
        let mut p = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        p.step = step;
        p.table = table;
        self.rows.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// `n` more rows of the current table done.
    pub fn rows(&self, n: u64) {
        self.rows.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl std::fmt::Debug for Heartbeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Heartbeat").finish_non_exhaustive()
    }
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
    // References to the rows' values: nothing is copied.
    let all = tx.savepoint(|sp| {
        sp.execute(
            &sql,
            params_from_iter(batch.iter().flat_map(|(_, row)| row.iter())),
        )
    });
    if let Err(batch_error) = all {
        let one = insert_sql(table, 1)?;
        for (rowid, row) in batch.iter() {
            if let Err(e) = tx.savepoint(|sp| sp.execute(&one, row.as_slice())) {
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
    copy_table_with(src, tx, table, None)
}

/// [`copy_table`], counting the rows on `heartbeat` as they are loaded.
///
/// # Errors
///
/// As [`copy_table`].
pub fn copy_table_with(
    src: &Connection,
    tx: &wemailit_sql::Tx<'_>,
    table: &Table,
    heartbeat: Option<&Heartbeat>,
) -> Result<TableCopy> {
    let selected = table
        .sqlite_columns()
        .map(|c| ident(c.name))
        .collect::<Result<Vec<_>>>()?;
    // In `rowid` order: the table's own order, never sorted (the digest
    // does not depend on the order).
    let sql = format!(
        "SELECT rowid, {} FROM {} ORDER BY rowid",
        selected.join(", "),
        ident(table.name)?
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
        digest.end_row();
        copy.rows += 1;
        batch.push((rowid, values));
        if batch.len() >= per_batch || batch_bytes >= BATCH_BYTES {
            let n = batch.len() as u64;
            insert_batch(tx, table, &mut batch)?;
            batch_bytes = 0;
            if let Some(h) = heartbeat {
                h.rows(n);
            }
        }
    }
    let n = batch.len() as u64;
    insert_batch(tx, table, &mut batch)?;
    if let Some(h) = heartbeat {
        h.rows(n);
    }
    copy.digest = digest.finish();
    Ok(copy)
}

/// Whether the file has SQLite's `sqlite_sequence` table (made with the
/// first `AUTOINCREMENT` table).
fn has_sqlite_sequence(src: &Connection) -> Result<bool> {
    src.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master
                         WHERE type = 'table' AND name = 'sqlite_sequence')",
        [],
        |r| r.get(0),
    )
    .map_err(sqlite)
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
        if has_sqlite_sequence(src)? {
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
    // Any order (see `RowDigest`).
    let sql = format!("SELECT {} FROM {}", names.join(", "), ident(table.name)?);
    let mut digest = RowDigest::new();
    let mut rows = 0u64;
    tx.query_until(&sql, (), |row| {
        for (i, column) in table.columns.iter().enumerate() {
            let v = row.get_ref(i)?;
            // A flag reads back as BOOLEAN; the digest counts it as 0/1, as
            // it was read from SQLite.
            let v = match (column.kind, v) {
                (
                    Kind::Bool | Kind::IntFlag | Kind::Int,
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
        digest.end_row();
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

/// Checks the file names of a record read back from the database before they
/// are joined to the data directory: `source` must be `file_name`, and
/// `renamed_to` exactly what [`imported_name`] makes of it (no separators,
/// no `..`), so a changed record cannot move a file anywhere else.
///
/// # Errors
///
/// Any other name.
pub fn check_record_names(record: &ImportRecord, file_name: &str) -> Result<()> {
    let stamp = record
        .renamed_to
        .strip_prefix(file_name)
        .and_then(|rest| rest.strip_prefix(".imported-"))
        .map(str::as_bytes);
    let stamp_ok = stamp.is_some_and(|s| {
        s.len() == 16
            && s[..8].iter().all(u8::is_ascii_digit)
            && s[8] == b'T'
            && s[9..15].iter().all(u8::is_ascii_digit)
            && s[15] == b'Z'
    });
    anyhow::ensure!(
        record.source == file_name && stamp_ok,
        "the import record of {file_name} in the database names files WeMailIt never uses; the \
         record was changed. The old file is left where it is"
    );
    Ok(())
}

/// Renames `from` to `to` only when nothing is at `to`: a hard link under the
/// new name (which fails when the name is taken, whatever appeared there
/// meanwhile), then the old name removed. Never replaces a file.
///
/// Where the file system has no hard links (FAT, exFAT, some network
/// shares: the link fails with anything but "already exists" or "not
/// found"), a plain rename after checking that nothing, not even a dangling
/// link, is at `to`. The rename itself would replace a file, so between the
/// check and the rename there is a short window in which a file someone
/// else puts at that exact name (`<file>.imported-<stamp>`, in the server's
/// own data directory) is replaced; nothing WeMailIt makes uses that name.
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    rename_no_replace_with(from, to, &|a, b| std::fs::hard_link(a, b))
}

/// [`rename_no_replace`] with the hard link made by `link` (tests: a file
/// system without hard links).
fn rename_no_replace_with(
    from: &Path,
    to: &Path,
    link: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    match link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(e) if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::NotFound) => Err(e),
        Err(link_error) => {
            match std::fs::symlink_metadata(to) {
                Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            tracing::info!(
                file = %from.display(),
                "the file system has no hard links ({}); renaming the old file in place",
                link_error.kind()
            );
            std::fs::rename(from, to)
        }
    }
}

/// After the import committed: renames `<dir>/<source>` to
/// `<dir>/<renamed_to>`, then its side files (`-journal`, `-wal`, `-shm`) to
/// the same name plus their suffix. The record's names are checked first
/// ([`check_record_names`]). A file at the old name is renamed only when it
/// is still the imported one (same SHA-256), and a file is never replaced
/// ([`rename_no_replace`]). When the new name already holds the same bytes
/// (a crash between the two steps of that rename), only the old name is
/// removed: the file itself stays under its new name. On Unix the renamed
/// files are made owner-only. Safe to run again after a crash at any point.
///
/// # Errors
///
/// A changed record, or file errors (the caller logs them; the next start
/// tries again).
pub fn finish_renames(dir: &Path, file_name: &str, record: &ImportRecord) -> Result<RenameOutcome> {
    check_record_names(record, file_name)?;
    let main = dir.join(&record.source);
    let target = dir.join(&record.renamed_to);
    let mut outcome = RenameOutcome::AlreadyRenamed;
    if regular_file_at(&main)? {
        // Cheap looks first, so a state that stays (a taken name, a changed
        // file) does not read a file of many GiB at every start: another
        // size is another file, and a new name taken by a file that cannot
        // be the imported one is left as it is.
        let main_meta = std::fs::symlink_metadata(&main)
            .with_context(|| format!("cannot check {}", main.display()))?;
        if main_meta.len() != record.source_bytes {
            return Ok(RenameOutcome::DifferentFile);
        }
        if taken_by_another(&target, &main_meta)? {
            return Ok(RenameOutcome::TargetTaken);
        }
        if file_sha256(&main)? != record.source_sha256 {
            return Ok(RenameOutcome::DifferentFile);
        }
        match rename_no_replace(&main, &target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !(regular_file_at(&target)? && file_sha256(&target)? == record.source_sha256) {
                    return Ok(RenameOutcome::TargetTaken);
                }
                // The new name already holds the imported file: drop the
                // old name only.
                std::fs::remove_file(&main)
                    .with_context(|| format!("cannot finish renaming {}", main.display()))?;
            }
            Err(e) => {
                return Err(anyhow!(e).context(format!(
                    "cannot rename {} to {}",
                    main.display(),
                    target.display()
                )))
            }
        }
        owner_only(&target);
        outcome = RenameOutcome::Renamed;
    }
    // The main file is gone from its old name: its side files follow it.
    let mut taken = false;
    for suffix in SIDE_SUFFIXES {
        let side = dir.join(format!("{}{suffix}", record.source));
        let side_target = dir.join(format!("{}{suffix}", record.renamed_to));
        if !regular_file_at(&side)? {
            continue;
        }
        match rename_no_replace(&side, &side_target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Left alone unless the new name holds the same bytes, and
                // said: a side file left at the old name would be opened
                // with a `mail.db` put back there (a `-journal` is then a
                // hot journal).
                if !(regular_file_at(&side_target)?
                    && file_sha256(&side_target)? == file_sha256(&side)?)
                {
                    tracing::warn!(
                        file = %side.display(),
                        taken = %side_target.display(),
                        "a side file of the imported old database stays under its old name: its \
                         new name is taken by another file. Move one of them away"
                    );
                    taken = true;
                    continue;
                }
                std::fs::remove_file(&side)
                    .with_context(|| format!("cannot finish renaming {}", side.display()))?;
            }
            Err(e) => {
                return Err(anyhow!(e).context(format!(
                    "cannot rename {} to {}",
                    side.display(),
                    side_target.display()
                )))
            }
        }
        owner_only(&side_target);
        outcome = RenameOutcome::Renamed;
    }
    if taken {
        return Ok(RenameOutcome::TargetTaken);
    }
    Ok(outcome)
}

/// Whether `target` is taken by something that cannot be the imported file
/// `main` (metadata `main_meta`) under its new name: not a regular file, or
/// another size or modification time. A hard link of `main` (what a crash
/// between the two steps of [`rename_no_replace`] leaves) shares both, and
/// is then told apart by its bytes.
fn taken_by_another(target: &Path, main_meta: &std::fs::Metadata) -> Result<bool> {
    match std::fs::symlink_metadata(target) {
        Ok(m) => Ok(!m.is_file()
            || m.len() != main_meta.len()
            || m.modified().ok() != main_meta.modified().ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => bail!("cannot check {}: {}", target.display(), e.kind()),
    }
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

    /// Without hard links (the link fails as "unsupported"), the rename
    /// falls back to a plain rename when the new name is free, and never
    /// replaces a file that is already there.
    #[test]
    fn renaming_without_hard_links_never_replaces() {
        let dir = std::env::temp_dir().join(format!(
            "wemailit-rename-test-{}-{}",
            std::process::id(),
            hex(&crate::crypto::random_bytes::<4>().unwrap())
        ));
        std::fs::create_dir(&dir).unwrap();
        let no_links = |_: &Path, _: &Path| -> std::io::Result<()> {
            Err(std::io::ErrorKind::Unsupported.into())
        };
        let (from, to) = (dir.join("a.db"), dir.join("a.db.imported-x"));
        std::fs::write(&from, b"old").unwrap();
        rename_no_replace_with(&from, &to, &no_links).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"old");

        std::fs::write(&from, b"newer").unwrap();
        let e = rename_no_replace_with(&from, &to, &no_links).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&from).unwrap(), b"newer");
        assert_eq!(std::fs::read(&to).unwrap(), b"old", "never replaced");

        // With hard links: the same, never replacing.
        let e = rename_no_replace(&from, &to).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Too little free space is refused with the amount needed; enough, or
    /// not known (Windows), goes ahead.
    #[test]
    fn free_space_is_checked_before_the_copy() {
        const MIB: u64 = 1024 * 1024;
        let needed = space_needed(100 * MIB);
        assert_eq!(needed, 264 * MIB);
        let dir = Path::new("data");
        let e = format!(
            "{:#}",
            check_free_space(dir, needed, Some(needed - 1)).unwrap_err()
        );
        assert!(e.contains("needs about 264 MiB"), "{e}");
        assert!(e.contains("has 264 MiB free"), "{e}");
        assert!(e.contains("database's disk"), "{e}");
        check_free_space(dir, needed, Some(needed)).unwrap();
        check_free_space(dir, needed, None).unwrap();
        assert_eq!(human_bytes(20 * 1024 * MIB), "20 GiB");
        assert_eq!(space_needed(u64::MAX), u64::MAX);
    }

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
    }

    /// The digest of a set of rows does not depend on their order, but on
    /// every value and on how often a row repeats.
    #[test]
    fn the_row_digest_is_of_the_set() {
        let digest = |rows: &[&[i64]]| {
            let mut d = RowDigest::new();
            for row in rows {
                for v in *row {
                    d.int(*v);
                }
                d.end_row();
            }
            d.finish()
        };
        assert_eq!(digest(&[&[1, 2], &[3, 4]]), digest(&[&[3, 4], &[1, 2]]));
        assert_ne!(digest(&[&[1, 2], &[3, 4]]), digest(&[&[1, 2], &[3, 5]]));
        assert_ne!(digest(&[&[1, 2]]), digest(&[&[1, 2], &[1, 2]]));
        assert_ne!(digest(&[&[1, 2], &[3, 4]]), digest(&[&[1, 3], &[2, 4]]));
    }

    #[test]
    fn text_is_fixed_as_the_mail_store_writes_it() {
        assert_eq!(Fix::Keep.apply("a\0"), None);
        assert_eq!(Fix::Nul.apply("a\0").as_deref(), Some("a\u{FFFD}"));
        assert_eq!(Fix::Nul.apply("plain"), None);
        let long = "x".repeat(3000);
        assert_eq!(Fix::Key.apply(&long).map(|k| k.len()), Some(2000));
        let column = Column::text_fixed("t", Fix::Nul);
        assert_eq!(
            convert(&T, &column, 1, SqliteValue::Text(b"a\0b")).unwrap(),
            Value::Text("a\u{FFFD}b".into())
        );
        let flag = Column::int_flag("f");
        assert_eq!(
            convert(&T, &flag, 1, SqliteValue::Integer(1)).unwrap(),
            Value::Integer(1)
        );
        assert!(convert(&T, &flag, 1, SqliteValue::Integer(3)).is_err());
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
