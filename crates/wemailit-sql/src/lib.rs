//! # wemailit-sql
//!
//! One small, rusqlite-shaped database API over two back ends:
//!
//! - **SQLite** through `rusqlite`, always compiled (the desktop app's store,
//!   and the reader of old server files during the import), and
//! - **PostgreSQL** through the synchronous `postgres` crate, behind the cargo
//!   feature `postgres` (the server).
//!
//! Store code keeps its synchronous shape: a [`Conn`] runs [`Conn::execute`],
//! [`Conn::query_row`], [`Conn::query_opt`], [`Conn::query_map`] and
//! [`Conn::batch`]; a [`Tx`] guard (from [`Conn::read`], [`Conn::write`] or
//! [`Conn::write_immediate`]) rolls back when dropped without
//! [`Tx::commit`]. SQL is written once with SQLite-style `?` or `?N`
//! placeholders; on PostgreSQL they are rewritten to `$N` by a small lexer
//! ([`rewrite`]) that skips strings, quoted identifiers and comments.
//!
//! [`Conn::prepare_cached`] and [`Conn::prepare`] give a [`Stmt`] for SQL run
//! many times (shaped like rusqlite's statements, so ported code keeps its
//! loops), and [`Conn::watch`] stops the statements run under a deadline or
//! a cancel flag ([`watch`]).
//!
//! ## Values
//!
//! Parameters implement [`Param`] (integers, `bool`, floats, text, bytes,
//! `Option`, [`Value`], and `[i64]` lists) and are passed with [`params!`], as
//! an array or slice of one type (`[id]`, `&[a, b]`), or as a `Vec<Value>`.
//! Text containing NUL is refused on both back ends. Columns are read with [`Row::get`] into any [`FromValue`].
//! Both directions are lenient in the same way on both back ends: an integer
//! binds to `SMALLINT`, `INTEGER` or `BIGINT` (range-checked) and to `BOOLEAN`
//! (0 or 1 only); a `bool` binds to `BOOLEAN` or to an integer column as 0/1;
//! an integer reads from any integer column, from `BOOLEAN` and from an
//! integral `NUMERIC` (what `SUM(bigint)` returns). A `u32` is never bound as
//! PostgreSQL's `OID`, which is what `postgres-types` would do with it.
//!
//! ## Errors
//!
//! [`Error`] never contains parameter values. A PostgreSQL error is rendered
//! from its SQLSTATE and the schema object names it carries (constraint,
//! table, column) only: the server's message, `DETAIL`, `HINT` and `WHERE`
//! are dropped, because `DETAIL` repeats key values (addresses, token
//! hashes) and some messages repeat input. [`Error::class`] sorts errors into
//! [`ErrorClass`] (connection lost, cancelled, serialization, constraint, busy).
//!
//! ## Threads
//!
//! A PostgreSQL [`Conn`] drives its own single-threaded Tokio runtime with
//! `block_on`, so connecting and running statements must never happen on an
//! async runtime worker thread (it panics there). Use it from
//! `tokio::task::spawn_blocking`, from a plain thread, or from inside
//! `std::thread::scope`. Dropping a `Conn` and [`CancelHandle::cancel`] are
//! safe anywhere: on a runtime thread they hand the work to a plain thread.
//! SQLite connections have no such rule.
//!
//! ## Transactions
//!
//! A statement that fails inside a [`Tx`] makes [`Tx::commit`] roll back
//! and return [`Error::TransactionAborted`], on both back ends (PostgreSQL
//! cannot continue such a transaction). Run a statement that may fail inside
//! [`Tx::savepoint`]. [`Conn::write`] does not exclude other writers on
//! PostgreSQL; read-check-write code uses [`Conn::write_immediate`] with a
//! shared [`lock_key`]. [`Conn::read`] refuses writes on both back ends.
//!
//! ## Connection pooling
//!
//! The statement cache uses named server-side prepared statements, so
//! PostgreSQL must be reached directly or through a pooler in session mode
//! (`PgBouncer` transaction pooling does not work).

// The `test-support` feature exists for other crates' tests only (it is
// enabled from `[dev-dependencies]`). Refuse to build it optimised, so no
// release binary can contain the test database helpers.
#[cfg(all(feature = "test-support", not(debug_assertions)))]
compile_error!(
    "the `test-support` feature of wemailit-sql is for tests only and must not be \
     enabled in a release build"
);

mod conn;
mod error;
#[cfg(feature = "postgres")]
mod pg;
pub mod rewrite;
mod stmt;
#[cfg(feature = "test-support")]
pub mod testing;
mod value;
pub mod watch;

pub use conn::{CancelHandle, Conn, Row, Tx, TxKind};
#[cfg(feature = "postgres")]
pub use error::PgError;
pub use error::{Error, ErrorClass, OptionalExt, Result, SqliteError};
#[cfg(feature = "postgres")]
pub use pg::{validate_schema_name, PgConfig, SslMode, DEFAULT_LOCK_TIMEOUT};
pub use stmt::{MappedRows, Stmt};
pub use value::{params_from_iter, FromValue, Param, Params, ParamsFromIter, Value, ValueRef};
pub use watch::{Watch, WatchProbe};

/// The rusqlite this crate is built on, for SQLite-only code (pragmas, the
/// progress handler, the backup API) through [`Conn::as_sqlite`].
pub use rusqlite;

/// Which SQL dialect a [`Conn`] speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// SQLite (rusqlite).
    Sqlite,
    /// PostgreSQL.
    Postgres,
}

impl Dialect {
    /// Picks the SQLite or the PostgreSQL form of something (usually a SQL
    /// fragment) for this dialect.
    pub fn pick<T>(self, sqlite: T, postgres: T) -> T {
        match self {
            Self::Sqlite => sqlite,
            Self::Postgres => postgres,
        }
    }
}

/// A stable 64-bit key for PostgreSQL advisory locks, made from a name such as
/// `"wemailit.server.write"` (FNV-1a). The same name gives the same key in
/// every process and every build.
pub fn lock_key(name: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash.cast_signed()
}

/// Applies one PostgreSQL schema migration in the caller's transaction: runs
/// each of its `parts` (one batch each), then records `version` with
/// `applied_at` in the schema's `schema_version` table. The one step shared by
/// both stores' migrations (the server's own and the mail store's) and by the
/// imports of their old SQLite files, which run the migrations after the
/// baseline inside the import's transaction.
///
/// # Errors
///
/// The first part that fails (the caller names the migration), or the
/// `schema_version` insert.
pub fn apply_migration(tx: &Conn, parts: &[&str], version: i64, applied_at: i64) -> Result<()> {
    for part in parts {
        tx.batch(part)?;
    }
    tx.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (?1, ?2)",
        crate::params![version, applied_at],
    )?;
    Ok(())
}

/// For an import that created a store's baseline (`migrations[0]`) itself in
/// `tx`: records the baseline as version 1, then applies every later
/// migration with [`apply_migration`], all with `applied_at`, as the store's
/// own migration would have, one version after the other. Returns the last
/// version (`migrations.len()`).
///
/// # Errors
///
/// The version whose migration failed, and the error.
pub fn apply_after_baseline(
    tx: &Conn,
    migrations: &[&[&str]],
    applied_at: i64,
) -> std::result::Result<i64, (i64, Error)> {
    let mut version = 1i64;
    apply_migration(tx, &[], version, applied_at).map_err(|e| (version, e))?;
    for parts in migrations.iter().skip(1) {
        version += 1;
        apply_migration(tx, parts, version, applied_at).map_err(|e| (version, e))?;
    }
    Ok(version)
}

/// Builds the parameter list of one statement, like rusqlite's `params!`:
/// `conn.execute("UPDATE t SET a = ?1 WHERE id = ?2", params![a, id])`.
#[macro_export]
macro_rules! params {
    () => {
        &[] as &[&dyn $crate::Param]
    };
    ($($param:expr),+ $(,)?) => {
        &[$(&$param as &dyn $crate::Param),+] as &[&dyn $crate::Param]
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_keys_are_stable_and_distinct() {
        // FNV-1a of the empty string is the offset basis.
        assert_eq!(lock_key(""), 0xcbf2_9ce4_8422_2325_u64.cast_signed());
        assert_eq!(lock_key("wemailit.mail"), lock_key("wemailit.mail"));
        assert_ne!(lock_key("wemailit.mail"), lock_key("wemailit.server.write"));
    }

    #[test]
    fn dialect_picks() {
        assert_eq!(Dialect::Sqlite.pick("rowid", "seq"), "rowid");
        assert_eq!(Dialect::Postgres.pick("rowid", "seq"), "seq");
    }
}
