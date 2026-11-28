//! [`Conn`], [`Tx`] and [`Row`]: the API store code uses.

use std::cell::Cell;
use std::ops::{ControlFlow, Deref};
use std::path::Path;
use std::time::Duration;

use crate::value::{FromValue, Params, ValueRef};
use crate::{params, Dialect, Error, Result};

/// rusqlite's prepared-statement cache size (its default is 16), the same
/// bound as the PostgreSQL statement cache.
const STATEMENT_CACHE: usize = 256;

/// One database connection, SQLite or PostgreSQL.
///
/// PostgreSQL calls fetch their rows before the row closure runs (except
/// [`Conn::query_until`] inside a transaction, which fetches in batches), so
/// a row closure may use the same connection again, as it may with rusqlite.
/// Neither back end's connection is `Sync`; a `Conn` is `Send`.
///
/// # Transactions and failed statements
///
/// After a statement fails inside a PostgreSQL transaction, the server
/// refuses every further statement and turns `COMMIT` into a rollback.
/// SQLite would carry on and commit the rest. This crate applies one rule on
/// both back ends: once a statement inside a [`Tx`] fails with a database
/// error, [`Tx::commit`] rolls back and returns [`Error::TransactionAborted`].
/// A statement that is allowed to fail (an insert that may hit a unique
/// constraint) runs inside [`Tx::savepoint`], which undoes just that
/// statement and keeps the transaction usable.
pub struct Conn {
    inner: Inner,
    in_tx: Cell<bool>,
    /// A statement failed with a database error inside the open transaction
    /// (or the innermost open savepoint).
    failed: Cell<bool>,
    /// How many savepoints are open (their names are numbered).
    savepoints: Cell<u32>,
}

enum Inner {
    Sqlite(rusqlite::Connection),
    #[cfg(feature = "postgres")]
    Pg(Box<crate::pg::PgConn>),
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn")
            .field("dialect", &self.dialect())
            .field("in_transaction", &self.in_tx.get())
            .finish_non_exhaustive()
    }
}

impl From<rusqlite::Connection> for Conn {
    fn from(conn: rusqlite::Connection) -> Self {
        Self::from_sqlite(conn)
    }
}

/// Binds one value for rusqlite.
struct SqliteArg<'a>(ValueRef<'a>);

impl rusqlite::ToSql for SqliteArg<'_> {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, Value as V, ValueRef as R};
        Ok(match self.0 {
            ValueRef::Null => ToSqlOutput::Borrowed(R::Null),
            ValueRef::Integer(i) => ToSqlOutput::Borrowed(R::Integer(i)),
            ValueRef::Real(f) => ToSqlOutput::Borrowed(R::Real(f)),
            ValueRef::Bool(b) => ToSqlOutput::Borrowed(R::Integer(i64::from(b))),
            ValueRef::Text(s) => ToSqlOutput::Borrowed(R::Text(s.as_bytes())),
            ValueRef::Blob(b) => ToSqlOutput::Borrowed(R::Blob(b)),
            // A JSON array, for `IN (SELECT value FROM json_each(?))`.
            ValueRef::IntList(list) => {
                let items: Vec<String> = list.iter().map(i64::to_string).collect();
                ToSqlOutput::Owned(V::Text(format!("[{}]", items.join(","))))
            }
        })
    }
}

fn sqlite_args<'a>(
    values: &'a [ValueRef<'a>],
) -> rusqlite::ParamsFromIter<impl Iterator<Item = SqliteArg<'a>>> {
    rusqlite::params_from_iter(values.iter().map(|v| SqliteArg(*v)))
}

/// Prepares a statement on SQLite. In debug builds the SQL also goes through
/// the PostgreSQL placeholder rewriter, so SQLite tests fail on SQL that
/// would fail on PostgreSQL (mixed `?`/`?N`, gaps in `?N`, `??`).
fn sqlite_prepare<'c>(
    c: &'c rusqlite::Connection,
    sql: &str,
) -> Result<rusqlite::CachedStatement<'c>> {
    #[cfg(debug_assertions)]
    crate::rewrite::to_dollar(sql)?;
    Ok(c.prepare_cached(sql)?)
}

// Parameters are taken by value, as rusqlite takes them, so `params![..]`,
// `()` and a `Vec<Value>` all work at call sites unchanged.
#[allow(clippy::needless_pass_by_value)]
impl Conn {
    /// Wraps an open rusqlite connection (pragmas and migrations stay the
    /// caller's business).
    pub fn from_sqlite(conn: rusqlite::Connection) -> Self {
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        Self::new(Inner::Sqlite(conn))
    }

    fn new(inner: Inner) -> Self {
        Self {
            inner,
            in_tx: Cell::new(false),
            failed: Cell::new(false),
            savepoints: Cell::new(0),
        }
    }

    /// Notes a database error inside a transaction (see the type's
    /// documentation), and passes the result on.
    fn track<T>(&self, result: Result<T>) -> Result<T> {
        if let Err(e) = &result {
            if self.in_tx.get() && e.aborts_transaction() {
                self.failed.set(true);
            }
        }
        result
    }

    /// Opens (or creates) a SQLite database file.
    ///
    /// # Errors
    ///
    /// When SQLite cannot open the file.
    pub fn open_sqlite(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::from_sqlite(rusqlite::Connection::open(path)?))
    }

    /// Opens a private in-memory SQLite database (tests).
    ///
    /// # Errors
    ///
    /// When SQLite cannot allocate it.
    pub fn open_sqlite_in_memory() -> Result<Self> {
        Ok(Self::from_sqlite(rusqlite::Connection::open_in_memory()?))
    }

    /// Connects to PostgreSQL (TLS as configured, then
    /// `standard_conforming_strings = on` and `search_path` to the configured
    /// schema). Never call this, or run statements, on an async runtime
    /// worker thread; dropping the connection there is fine. See the crate
    /// documentation.
    ///
    /// # Errors
    ///
    /// Configuration, TLS, network or authentication failures.
    #[cfg(feature = "postgres")]
    pub fn connect(config: &crate::PgConfig) -> Result<Self> {
        Ok(Self::new(Inner::Pg(Box::new(crate::pg::PgConn::connect(
            config,
        )?))))
    }

    /// The dialect this connection speaks.
    pub fn dialect(&self) -> Dialect {
        match self.inner {
            Inner::Sqlite(_) => Dialect::Sqlite,
            #[cfg(feature = "postgres")]
            Inner::Pg(_) => Dialect::Postgres,
        }
    }

    /// The rusqlite connection underneath, for SQLite-only features
    /// (pragmas, the progress handler, the backup API).
    pub fn as_sqlite(&self) -> Option<&rusqlite::Connection> {
        match &self.inner {
            Inner::Sqlite(c) => Some(c),
            #[cfg(feature = "postgres")]
            Inner::Pg(_) => None,
        }
    }

    /// The rusqlite connection underneath, mutably (for example to install a
    /// progress handler).
    pub fn as_sqlite_mut(&mut self) -> Option<&mut rusqlite::Connection> {
        match &mut self.inner {
            Inner::Sqlite(c) => Some(c),
            #[cfg(feature = "postgres")]
            Inner::Pg(_) => None,
        }
    }

    /// Runs one statement and returns the number of rows it changed.
    ///
    /// # Errors
    ///
    /// Binding, placeholder or database errors.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        let values = params.values()?;
        self.track(match &self.inner {
            Inner::Sqlite(c) => (|| {
                let mut stmt = sqlite_prepare(c, sql)?;
                Ok(stmt.execute(sqlite_args(&values))?)
            })(),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p
                .execute(sql, &values)
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
        })
    }

    /// Runs a query and calls `f` for each row, in order. SQLite streams the
    /// rows; PostgreSQL fetches them all first (use [`Conn::query_until`] to
    /// stop early).
    ///
    /// # Errors
    ///
    /// Binding, placeholder or database errors, or the first error `f`
    /// returns.
    pub fn query_each<P, F>(&self, sql: &str, params: P, mut f: F) -> Result<()>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<()>,
    {
        let values = params.values()?;
        self.track(match &self.inner {
            Inner::Sqlite(c) => (|| {
                let mut stmt = sqlite_prepare(c, sql)?;
                let mut rows = stmt.query(sqlite_args(&values))?;
                while let Some(row) = rows.next()? {
                    f(&Row(RowInner::Sqlite(row)))?;
                }
                Ok(())
            })(),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => (|| {
                for row in &p.query(sql, &values)? {
                    f(&Row(RowInner::Pg(row)))?;
                }
                Ok(())
            })(),
        })
    }

    /// Runs a query and calls `f` for each row until it returns
    /// `ControlFlow::Break` (a byte budget, a limit computed while reading).
    ///
    /// SQLite stops reading rows there. PostgreSQL inside a transaction reads
    /// through a cursor 256 rows at a time and closes it, so the rows after
    /// the stop are never computed or sent; outside a transaction (a cursor
    /// needs one) it fetches all rows first and stops calling `f`. Add a
    /// `LIMIT` where the bound is known in advance.
    ///
    /// # Errors
    ///
    /// As [`Conn::query_each`].
    pub fn query_until<P, F>(&self, sql: &str, params: P, mut f: F) -> Result<()>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<ControlFlow<()>>,
    {
        let values = params.values()?;
        self.track(match &self.inner {
            Inner::Sqlite(c) => (|| {
                let mut stmt = sqlite_prepare(c, sql)?;
                let mut rows = stmt.query(sqlite_args(&values))?;
                while let Some(row) = rows.next()? {
                    if f(&Row(RowInner::Sqlite(row)))?.is_break() {
                        break;
                    }
                }
                Ok(())
            })(),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p.query_until(sql, &values, self.in_tx.get(), |row| {
                f(&Row(RowInner::Pg(row)))
            }),
        })
    }

    /// Runs a query and maps every row.
    ///
    /// # Errors
    ///
    /// As [`Conn::query_each`].
    pub fn query_map<P, T, F>(&self, sql: &str, params: P, mut f: F) -> Result<Vec<T>>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        let mut out = Vec::new();
        self.query_each(sql, params, |row| {
            out.push(f(row)?);
            Ok(())
        })?;
        Ok(out)
    }

    /// Runs a query and maps its first row, or returns `None` when there is
    /// none (rusqlite's `query_row(...).optional()`). PostgreSQL keeps only
    /// the first row in memory (the others are read and dropped, so an error
    /// in a later row still counts); add `LIMIT 1` where more rows can match.
    ///
    /// # Errors
    ///
    /// As [`Conn::query_each`].
    pub fn query_opt<P, T, F>(&self, sql: &str, params: P, f: F) -> Result<Option<T>>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        let values = params.values()?;
        self.track(match &self.inner {
            Inner::Sqlite(c) => (|| {
                let mut stmt = sqlite_prepare(c, sql)?;
                let mut rows = stmt.query(sqlite_args(&values))?;
                match rows.next()? {
                    Some(row) => f(&Row(RowInner::Sqlite(row))).map(Some),
                    None => Ok(None),
                }
            })(),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p
                .query_first(sql, &values)
                .and_then(|row| row.map(|row| f(&Row(RowInner::Pg(&row)))).transpose()),
        })
    }

    /// Runs a query and maps its first row.
    ///
    /// # Errors
    ///
    /// [`Error::NoRows`] when there is no row; otherwise as
    /// [`Conn::query_each`].
    pub fn query_row<P, T, F>(&self, sql: &str, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        self.query_opt(sql, params, f)?.ok_or(Error::NoRows)
    }

    /// Runs several statements without parameters (schema changes). No
    /// placeholder rewriting happens here. On PostgreSQL the statement cache
    /// is cleared afterwards, since cached plans may refer to changed tables.
    ///
    /// Never put transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`,
    /// `SAVEPOINT`) or `SET standard_conforming_strings` / `RESET ALL` /
    /// `DISCARD ALL` here: use [`Conn::write`] and friends, which keep the
    /// adapter's own state in step.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn batch(&self, sql: &str) -> Result<()> {
        self.track(match &self.inner {
            Inner::Sqlite(c) => c.execute_batch(sql).map_err(Error::from),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => {
                let result = p.simple(sql);
                p.clear_cache();
                result
            }
        })
    }

    /// Forgets every cached prepared statement.
    pub fn clear_statement_cache(&self) {
        match &self.inner {
            Inner::Sqlite(c) => c.flush_prepared_statement_cache(),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p.clear_cache(),
        }
    }

    /// How many prepared statements the PostgreSQL statement cache holds
    /// (`None` on SQLite, whose cache rusqlite keeps). For tests.
    #[doc(hidden)]
    pub fn pg_statement_cache_len(&self) -> Option<usize> {
        match &self.inner {
            Inner::Sqlite(_) => None,
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => Some(p.cache_len()),
        }
    }

    /// How many statements PostgreSQL has prepared on this connection (cache
    /// misses; `None` on SQLite). For tests that check the cache stays
    /// stable.
    #[doc(hidden)]
    pub fn pg_prepared_count(&self) -> Option<u64> {
        match &self.inner {
            Inner::Sqlite(_) => None,
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => Some(p.prepared_count()),
        }
    }

    /// Limits how long each following statement on this connection may run,
    /// outside transactions as well (`None`: no limit). PostgreSQL `SET
    /// statement_timeout`; a statement over the limit fails with
    /// [`crate::ErrorClass::Cancelled`]. A no-op on SQLite, where the
    /// engine's progress handler does this job. The connection's default
    /// comes from [`crate::PgConfig::with_statement_timeout`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn set_statement_timeout(&self, limit: Option<Duration>) -> Result<()> {
        self.set_timeout("statement_timeout", false, limit)
    }

    /// Limits how long each following statement waits for a lock (row
    /// locks, `ALTER TABLE`, and the advisory lock of
    /// [`Conn::write_immediate`]); `None`: no limit. PostgreSQL `SET
    /// lock_timeout`; a wait over the limit fails with
    /// [`crate::ErrorClass::Busy`]. A no-op on SQLite (its busy timeout is a
    /// pragma). The connection's default comes from
    /// [`crate::PgConfig::with_lock_timeout`].
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn set_lock_timeout(&self, limit: Option<Duration>) -> Result<()> {
        self.set_timeout("lock_timeout", false, limit)
    }

    fn set_timeout(&self, name: &str, local: bool, limit: Option<Duration>) -> Result<()> {
        match self.dialect() {
            Dialect::Sqlite => Ok(()),
            Dialect::Postgres => {
                // An integer formatted by Rust and a fixed name: nothing from
                // outside reaches the SQL. 0 means no limit.
                let ms = limit.map_or(0, |d| d.as_millis().clamp(1, i32::MAX as u128));
                let scope = if local { "LOCAL " } else { "" };
                self.track(self.control(&format!("SET {scope}{name} = {ms}")))
            }
        }
    }

    /// True when the connection is unusable (the PostgreSQL client is
    /// closed); drop it and connect again.
    pub fn is_broken(&self) -> bool {
        match &self.inner {
            Inner::Sqlite(_) => false,
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p.is_closed(),
        }
    }

    /// True while a [`Tx`] is open on this connection (on SQLite also when
    /// SQLite itself is not in autocommit mode).
    pub fn in_transaction(&self) -> bool {
        match &self.inner {
            Inner::Sqlite(c) => self.in_tx.get() || !c.is_autocommit(),
            #[cfg(feature = "postgres")]
            Inner::Pg(_) => self.in_tx.get(),
        }
    }

    /// A handle that can cancel the statement running on this connection
    /// from another thread.
    pub fn cancel_handle(&self) -> CancelHandle {
        match &self.inner {
            Inner::Sqlite(c) => CancelHandle(CancelInner::Sqlite(c.get_interrupt_handle())),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => CancelHandle(CancelInner::Pg(p.cancel_handle())),
        }
    }

    /// Takes a session-level advisory lock without waiting (PostgreSQL
    /// `pg_try_advisory_lock`; see [`crate::lock_key`]). It is held until the
    /// connection closes. Returns false when another session holds it. On
    /// SQLite it always succeeds (SQLite's own file locks apply).
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn try_advisory_lock(&self, key: i64) -> Result<bool> {
        match self.dialect() {
            Dialect::Sqlite => Ok(true),
            Dialect::Postgres => {
                self.query_row("SELECT pg_try_advisory_lock(?1)", params![key], |r| {
                    r.get(0)
                })
            }
        }
    }

    /// Begins a read transaction: one snapshot for all its statements, and
    /// no writes on either back end (PostgreSQL `REPEATABLE READ READ ONLY`;
    /// SQLite `BEGIN` with `PRAGMA query_only` on until it ends, its
    /// snapshot starting at the first read, as in WAL mode today). A write
    /// inside fails with [`crate::ErrorClass::ReadOnly`].
    ///
    /// # Errors
    ///
    /// [`Error::NestedTransaction`], or database errors.
    pub fn read(&self) -> Result<Tx<'_>> {
        self.begin(TxKind::Read, None)
    }

    /// Begins a write transaction that does NOT exclude other writers
    /// (PostgreSQL `BEGIN`, read committed, row locks only; SQLite `BEGIN`,
    /// deferred, which takes SQLite's write lock at the first write and can
    /// then fail with [`crate::ErrorClass::Busy`]).
    ///
    /// Use it for writes that are correct whatever else commits meanwhile:
    /// single-statement changes, inserts guarded by a unique constraint,
    /// updates whose `WHERE` re-checks the condition. Code that reads, decides
    /// and then writes (a count check before an insert, a quota check) must
    /// use [`Conn::write_immediate`] with the key every such writer shares;
    /// on PostgreSQL two `write()` transactions run side by side.
    ///
    /// # Errors
    ///
    /// [`Error::NestedTransaction`], or database errors.
    pub fn write(&self) -> Result<Tx<'_>> {
        self.begin(TxKind::Write, None)
    }

    /// Begins a write transaction that first takes the write lock, so it
    /// runs alone among the transactions that take the same lock: SQLite
    /// `BEGIN IMMEDIATE` (one lock per database file, whatever `lock` is);
    /// on PostgreSQL `BEGIN` and `pg_advisory_xact_lock(lock)` in one round
    /// trip, which waits until no other transaction holds the same key
    /// (released at commit or rollback). Only the same key excludes: plain
    /// [`Conn::write`] transactions and other keys are not blocked. The wait
    /// is bounded by the connection's lock timeout
    /// ([`crate::PgConfig::with_lock_timeout`]); past it this fails with
    /// [`crate::ErrorClass::Busy`].
    ///
    /// # Errors
    ///
    /// [`Error::NestedTransaction`], or database errors.
    pub fn write_immediate(&self, lock: i64) -> Result<Tx<'_>> {
        self.begin(TxKind::WriteImmediate, Some(lock))
    }

    fn begin(&self, kind: TxKind, lock: Option<i64>) -> Result<Tx<'_>> {
        if self.in_transaction() {
            return Err(Error::NestedTransaction);
        }
        let mut restore_writes = false;
        match (self.dialect(), kind) {
            (Dialect::Sqlite, TxKind::WriteImmediate) => self.control("BEGIN IMMEDIATE")?,
            (Dialect::Sqlite | Dialect::Postgres, TxKind::Write) => self.control("BEGIN")?,
            (Dialect::Sqlite, TxKind::Read) => {
                let query_only: i64 = self.query_row("PRAGMA query_only", (), |r| r.get(0))?;
                // A connection opened read-only stays so after the read.
                restore_writes = query_only == 0;
                self.control("BEGIN; PRAGMA query_only = ON")?;
            }
            (Dialect::Postgres, TxKind::Read) => {
                self.control("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")?;
            }
            (Dialect::Postgres, TxKind::WriteImmediate) => {
                // An integer formatted by Rust: nothing from outside reaches
                // the SQL. One round trip for both.
                let key = lock.unwrap_or_default();
                if let Err(e) = self.control(&format!("BEGIN; SELECT pg_advisory_xact_lock({key})"))
                {
                    // The transaction is open (and aborted) when the lock
                    // failed, for example on lock_timeout.
                    let _ = self.control("ROLLBACK");
                    return Err(e);
                }
            }
        }
        self.in_tx.set(true);
        self.failed.set(false);
        Ok(Tx {
            conn: self,
            kind,
            open: true,
            restore_writes,
        })
    }

    /// Transaction control statements (no cache clearing).
    fn control(&self, sql: &str) -> Result<()> {
        match &self.inner {
            Inner::Sqlite(c) => Ok(c.execute_batch(sql)?),
            #[cfg(feature = "postgres")]
            Inner::Pg(p) => p.simple(sql),
        }
    }
}

/// What a [`Tx`] was begun as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxKind {
    /// [`Conn::read`].
    Read,
    /// [`Conn::write`].
    Write,
    /// [`Conn::write_immediate`].
    WriteImmediate,
}

/// An open transaction. It derefs to the [`Conn`], so the same query methods
/// work on it, and helpers taking `&Conn` accept `&tx`. Dropping it without
/// [`Tx::commit`] rolls back. After a failed statement it can only roll back
/// (see [`Conn`], "Transactions and failed statements").
#[must_use = "a transaction rolls back when dropped; call commit()"]
pub struct Tx<'c> {
    conn: &'c Conn,
    kind: TxKind,
    open: bool,
    /// SQLite read: turn `query_only` off again at the end.
    restore_writes: bool,
}

impl std::fmt::Debug for Tx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tx")
            .field("kind", &self.kind)
            .field("open", &self.open)
            .finish()
    }
}

impl Deref for Tx<'_> {
    type Target = Conn;

    fn deref(&self) -> &Conn {
        self.conn
    }
}

impl Tx<'_> {
    /// What this transaction was begun as.
    pub fn kind(&self) -> TxKind {
        self.kind
    }

    /// Commits. If the commit fails the transaction is rolled back.
    ///
    /// # Errors
    ///
    /// [`Error::TransactionAborted`] (after rolling back) when a statement
    /// in the transaction failed outside a savepoint; database errors (for
    /// example a serialization failure at commit).
    pub fn commit(mut self) -> Result<()> {
        self.open = false;
        if self.conn.failed.get() {
            let _ = self.conn.control("ROLLBACK");
            self.end();
            return Err(Error::TransactionAborted);
        }
        // On PostgreSQL `COMMIT` of an aborted transaction answers ROLLBACK
        // without an error. `SELECT 1` first, in the same round trip, fails
        // with 25P02 in that state, so a failure this adapter did not see
        // (there should be none) still cannot pass for a commit.
        let sql = self.conn.dialect().pick("COMMIT", "SELECT 1; COMMIT");
        let result = self.conn.control(sql);
        if result.is_err() {
            // SQLite keeps the transaction open after a failed COMMIT (busy);
            // PostgreSQL has already ended it (this is then a no-op notice),
            // or is still in it after the `SELECT 1` failed.
            let _ = self.conn.control("ROLLBACK");
        }
        self.end();
        result.map_err(|e| {
            if e.sqlstate() == Some("25P02") {
                Error::TransactionAborted
            } else {
                e
            }
        })
    }

    /// Rolls back.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn rollback(mut self) -> Result<()> {
        self.open = false;
        let result = self.conn.control("ROLLBACK");
        self.end();
        result
    }

    /// The connection's state after the transaction ended.
    fn end(&self) {
        if self.restore_writes {
            let _ = self.conn.control("PRAGMA query_only = OFF");
        }
        self.conn.in_tx.set(false);
        self.conn.failed.set(false);
        self.conn.savepoints.set(0);
    }

    /// Runs `f` inside a savepoint (`SAVEPOINT`, then `RELEASE`, the same
    /// SQL on both back ends). When `f` fails, or a statement inside it
    /// failed, everything `f` did is rolled back to the savepoint and the
    /// transaction stays usable: this is how to try a statement that may
    /// fail (an insert that may hit a unique constraint) and carry on.
    ///
    /// ```ignore
    /// let tx = conn.write()?;
    /// match tx.savepoint(|sp| sp.execute("INSERT INTO t (k) VALUES (?1)", params![k])) {
    ///     Err(e) if e.is_constraint() => { /* already there */ }
    ///     other => { other?; }
    /// }
    /// tx.commit()?;
    /// ```
    ///
    /// Savepoints nest. Each one is a round trip to open and one to
    /// release.
    ///
    /// # Errors
    ///
    /// The error of `f`; [`Error::TransactionAborted`] when `f` returned
    /// `Ok` although a statement inside it failed (the error was swallowed);
    /// database errors from the savepoint statements themselves.
    pub fn savepoint<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let conn = self.conn;
        let depth = conn.savepoints.get();
        let name = format!("wemailit_sp_{depth}");
        conn.track(conn.control(&format!("SAVEPOINT {name}")))?;
        conn.savepoints.set(depth + 1);
        let failed_before = conn.failed.replace(false);
        let result = f(self);
        conn.savepoints.set(depth);
        let failed_inside = conn.failed.get();
        if result.is_ok() && !failed_inside {
            let released = conn.control(&format!("RELEASE SAVEPOINT {name}"));
            conn.failed.set(failed_before || released.is_err());
            return released.and(result);
        }
        let undone = conn.control(&format!(
            "ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name}"
        ));
        // Undone: the transaction is as it was before the savepoint.
        conn.failed.set(failed_before || undone.is_err());
        undone?;
        match result {
            Ok(_) => Err(Error::TransactionAborted),
            Err(e) => Err(e),
        }
    }

    /// Limits how long each following statement in this transaction may run
    /// (PostgreSQL `SET LOCAL statement_timeout`; a statement over the limit
    /// fails with [`crate::ErrorClass::Cancelled`]). A no-op on SQLite, where
    /// the engine's progress handler does this job.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn set_statement_timeout(&self, limit: Duration) -> Result<()> {
        self.conn
            .set_timeout("statement_timeout", true, Some(limit))
    }

    /// Limits how long each following statement in this transaction waits
    /// for a lock (PostgreSQL `SET LOCAL lock_timeout`; past it the
    /// statement fails with [`crate::ErrorClass::Busy`]). A no-op on SQLite.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub fn set_lock_timeout(&self, limit: Duration) -> Result<()> {
        self.conn.set_timeout("lock_timeout", true, Some(limit))
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if self.open {
            self.open = false;
            let _ = self.conn.control("ROLLBACK");
            self.end();
        }
    }
}

/// Cancels the statement running on a [`Conn`] from another thread
/// (`Send + Sync`). It may be used on any thread, an async runtime worker
/// included: on PostgreSQL the cancel request (a short connection of its
/// own) is then sent from a plain thread, which blocks the caller for that
/// round trip.
pub struct CancelHandle(CancelInner);

enum CancelInner {
    Sqlite(rusqlite::InterruptHandle),
    #[cfg(feature = "postgres")]
    Pg(crate::pg::PgCancel),
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CancelHandle")
    }
}

impl CancelHandle {
    /// Asks the back end to cancel the running statement, if any. The
    /// statement then fails with [`crate::ErrorClass::Cancelled`].
    ///
    /// Nothing is sent while no statement runs (SQLite ignores an interrupt
    /// then; on PostgreSQL the adapter checks first), so a cancel decided
    /// after the statement finished is dropped. Cancellation stays racy: a
    /// statement that is just finishing may complete, and on PostgreSQL a
    /// request already on its way when the statement ends can still reach
    /// the next statement on that connection, which then fails as
    /// cancelled. Cancel only work you would retry, and treat a cancelled
    /// statement you did not mean to cancel as retryable.
    ///
    /// # Errors
    ///
    /// When the cancel request cannot be sent (PostgreSQL).
    pub fn cancel(&self) -> Result<()> {
        match &self.0 {
            CancelInner::Sqlite(h) => {
                h.interrupt();
                Ok(())
            }
            #[cfg(feature = "postgres")]
            CancelInner::Pg(p) => p.cancel(),
        }
    }
}

/// One result row.
pub struct Row<'a>(RowInner<'a>);

enum RowInner<'a> {
    Sqlite(&'a rusqlite::Row<'a>),
    #[cfg(feature = "postgres")]
    Pg(&'a postgres::Row),
}

impl Row<'_> {
    /// Reads column `index` (0-based) as `T`, leniently (see the crate
    /// documentation).
    ///
    /// # Errors
    ///
    /// [`Error::Column`] when the value does not fit `T`, or the column does
    /// not exist.
    pub fn get<T: FromValue>(&self, index: usize) -> Result<T> {
        let value = self.get_ref(index)?;
        T::from_value(value).map_err(|reason| Error::Column { index, reason })
    }

    /// The raw value of column `index`.
    ///
    /// # Errors
    ///
    /// [`Error::Column`] for a missing column, text that is not UTF-8, or a
    /// PostgreSQL type this crate does not read.
    pub fn get_ref(&self, index: usize) -> Result<ValueRef<'_>> {
        match &self.0 {
            RowInner::Sqlite(r) => {
                use rusqlite::types::ValueRef as R;
                let value = r.get_ref(index).map_err(|_| Error::Column {
                    index,
                    reason: "no such column".into(),
                })?;
                Ok(match value {
                    R::Null => ValueRef::Null,
                    R::Integer(i) => ValueRef::Integer(i),
                    R::Real(f) => ValueRef::Real(f),
                    R::Text(t) => {
                        ValueRef::Text(std::str::from_utf8(t).map_err(|_| Error::Column {
                            index,
                            reason: "text is not valid UTF-8".into(),
                        })?)
                    }
                    R::Blob(b) => ValueRef::Blob(b),
                })
            }
            #[cfg(feature = "postgres")]
            RowInner::Pg(r) => crate::pg::column(r, index),
        }
    }

    /// How many columns the row has.
    pub fn len(&self) -> usize {
        match &self.0 {
            RowInner::Sqlite(r) => r.as_ref().column_count(),
            #[cfg(feature = "postgres")]
            RowInner::Pg(r) => r.len(),
        }
    }

    /// True for a row without columns.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The name of column `index`.
    pub fn column_name(&self, index: usize) -> Option<&str> {
        match &self.0 {
            RowInner::Sqlite(r) => r.as_ref().column_name(index).ok(),
            #[cfg(feature = "postgres")]
            RowInner::Pg(r) => r.columns().get(index).map(postgres::Column::name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_lists_bind_as_json_on_sqlite() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        let ids = vec![3i64, 1, 2];
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM json_each(?1) WHERE value IN (1, 3)",
                params![ids],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
        let empty: Vec<i64> = Vec::new();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM json_each(?1)", params![empty], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn sqlite_cancel_handle_interrupts() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        let handle = conn.cancel_handle();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                handle.cancel().unwrap();
            });
            let err = conn
                .query_row(
                    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) \
                     SELECT count(*) FROM c",
                    (),
                    |r| r.get::<i64>(0),
                )
                .unwrap_err();
            assert_eq!(err.class(), crate::ErrorClass::Cancelled, "{err}");
        });
        // Still usable.
        let one: i64 = conn.query_row("SELECT 1", (), |r| r.get(0)).unwrap();
        assert_eq!(one, 1);
    }

    #[test]
    fn sqlite_transaction_state_follows_sqlite() {
        // A transaction begun behind the adapter's back still counts.
        let conn = Conn::open_sqlite_in_memory().unwrap();
        conn.batch("BEGIN").unwrap();
        assert!(conn.in_transaction());
        assert!(matches!(conn.write(), Err(Error::NestedTransaction)));
        conn.batch("ROLLBACK").unwrap();
        assert!(!conn.in_transaction());
        conn.write().unwrap().commit().unwrap();
    }

    #[test]
    fn a_read_only_connection_stays_read_only_after_a_read() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        conn.batch("CREATE TABLE t (x INTEGER); PRAGMA query_only = ON")
            .unwrap();
        conn.read().unwrap().commit().unwrap();
        let err = conn.execute("INSERT INTO t VALUES (1)", ()).unwrap_err();
        assert_eq!(err.class(), crate::ErrorClass::ReadOnly, "{err}");
    }

    #[test]
    fn column_names_and_lengths() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        conn.query_row("SELECT 1 AS a, 'x' AS b", (), |r| {
            assert_eq!(r.len(), 2);
            assert!(!r.is_empty());
            assert_eq!(r.column_name(1), Some("b"));
            assert_eq!(r.column_name(5), None);
            assert!(matches!(
                r.get::<i64>(9),
                Err(Error::Column { index: 9, .. })
            ));
            Ok(())
        })
        .unwrap();
    }
}
