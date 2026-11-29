//! [`Stmt`]: one SQL text run many times, shaped like rusqlite's statements.

use std::ops::ControlFlow;

use crate::conn::{Conn, Row};
use crate::value::Params;
use crate::Result;

/// A statement from [`Conn::prepare_cached`] or [`Conn::prepare`], to run
/// once or many times (`insert.execute(..)` in a loop).
///
/// It holds the SQL text and the connection, nothing prepared: each call goes
/// through the connection's statement cache (SQLite's for
/// [`Conn::prepare_cached`], none for [`Conn::prepare`]; on PostgreSQL the
/// adapter's, which admits a text on its second use), so a `Stmt` keeps no
/// cursor open between calls and the connection stays usable meanwhile.
pub struct Stmt<'c> {
    pub(crate) conn: &'c Conn,
    pub(crate) sql: String,
    pub(crate) cached: bool,
}

impl std::fmt::Debug for Stmt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stmt")
            .field("cached", &self.cached)
            .finish_non_exhaustive()
    }
}

// Parameters by value and the statement by `&mut`, as rusqlite takes them,
// so ported call sites (`let mut stmt = ..`) need no change.
#[allow(clippy::needless_pass_by_value, clippy::needless_pass_by_ref_mut)]
impl Stmt<'_> {
    /// [`Conn::execute`].
    ///
    /// # Errors
    ///
    /// As [`Conn::execute`].
    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.conn.execute_in(&self.sql, params, self.cached)
    }

    /// [`Conn::query_row`].
    ///
    /// # Errors
    ///
    /// As [`Conn::query_row`].
    pub fn query_row<P, T, F>(&mut self, params: P, f: F) -> Result<T>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        self.query_opt(params, f)?.ok_or(crate::Error::NoRows)
    }

    /// [`Conn::query_opt`].
    ///
    /// # Errors
    ///
    /// As [`Conn::query_opt`].
    pub fn query_opt<P, T, F>(&mut self, params: P, f: F) -> Result<Option<T>>
    where
        P: Params,
        F: FnOnce(&Row<'_>) -> Result<T>,
    {
        self.conn.query_opt_in(&self.sql, params, self.cached, f)
    }

    /// [`Conn::query_each`].
    ///
    /// # Errors
    ///
    /// As [`Conn::query_each`].
    pub fn query_each<P, F>(&mut self, params: P, f: F) -> Result<()>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<()>,
    {
        self.conn.query_each_in(&self.sql, params, self.cached, f)
    }

    /// [`Conn::query_until`].
    ///
    /// # Errors
    ///
    /// As [`Conn::query_until`].
    pub fn query_until<P, F>(&mut self, params: P, f: F) -> Result<()>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<ControlFlow<()>>,
    {
        self.conn.query_until_in(&self.sql, params, self.cached, f)
    }

    /// Maps every row, as rusqlite's `query_map`: the rows come back as an
    /// iterator of `Result`s, so `.collect::<Result<Vec<_>>>()` and
    /// `for row in rows { row? }` work as with rusqlite. All rows are read
    /// (and mapped) before this returns; a failure is this call's error.
    ///
    /// # Errors
    ///
    /// As [`Conn::query_map`].
    pub fn query_map<P, T, F>(&mut self, params: P, mut f: F) -> Result<MappedRows<T>>
    where
        P: Params,
        F: FnMut(&Row<'_>) -> Result<T>,
    {
        let mut out = Vec::new();
        self.query_each(params, |row| {
            out.push(f(row)?);
            Ok(())
        })?;
        Ok(MappedRows(out.into_iter()))
    }
}

/// The rows of [`Stmt::query_map`], already read: every item is `Ok`.
#[derive(Debug)]
pub struct MappedRows<T>(std::vec::IntoIter<T>);

impl<T> Iterator for MappedRows<T> {
    type Item = Result<T>;

    fn next(&mut self) -> Option<Result<T>> {
        self.0.next().map(Ok)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> ExactSizeIterator for MappedRows<T> {}

#[cfg(test)]
mod tests {
    use crate::{params, Conn, Result};

    #[test]
    fn statements_run_again_and_map_like_rusqlite() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        conn.batch("CREATE TABLE t (k INTEGER PRIMARY KEY, v TEXT)")
            .unwrap();
        let mut insert = conn
            .prepare_cached("INSERT INTO t (k, v) VALUES (?1, ?2)")
            .unwrap();
        for (k, v) in [(1, "a"), (2, "b"), (3, "c")] {
            assert_eq!(insert.execute(params![k, v]).unwrap(), 1);
        }
        // A one-off statement, never cached, while the cached one lives.
        let rows = conn
            .prepare("SELECT v FROM t WHERE k >= ?1 ORDER BY k")
            .unwrap()
            .query_map([2], |r| r.get::<String>(0))
            .unwrap();
        assert_eq!(rows.len(), 2);
        let all: Vec<String> = rows.collect::<Result<_>>().unwrap();
        assert_eq!(all, ["b", "c"]);
        let one: Option<String> = insert
            .conn
            .prepare_cached("SELECT v FROM t WHERE k = ?1")
            .unwrap()
            .query_opt([9], |r| r.get(0))
            .unwrap();
        assert_eq!(one, None);
        let n: i64 = conn
            .prepare("SELECT count(*) FROM t")
            .unwrap()
            .query_row((), |r| r.get(0))
            .unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn a_failed_statement_through_a_stmt_still_aborts_the_transaction() {
        let conn = Conn::open_sqlite_in_memory().unwrap();
        conn.batch("CREATE TABLE t (k INTEGER PRIMARY KEY)")
            .unwrap();
        let tx = conn.write().unwrap();
        let mut insert = tx.prepare("INSERT INTO t (k) VALUES (?1)").unwrap();
        insert.execute([1]).unwrap();
        assert!(insert.execute([1]).unwrap_err().is_constraint());
        assert!(matches!(tx.commit(), Err(crate::Error::TransactionAborted)));
        let n: i64 = conn
            .query_row("SELECT count(*) FROM t", (), |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}
