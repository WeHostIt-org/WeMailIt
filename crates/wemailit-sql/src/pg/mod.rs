//! The PostgreSQL back end: connection, statement cache, parameter binding
//! and column decoding.

mod config;

pub(crate) use config::Tls;
pub use config::{validate_schema_name, PgConfig, SslMode, DEFAULT_LOCK_TIMEOUT};

use std::cell::{Cell, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::BuildHasher;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bytes::{BufMut, BytesMut};
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{to_sql_checked, FromSql, IsNull, ToSql, Type};

use crate::error::PgError;
use crate::rewrite;
use crate::value::ValueRef;
use crate::{Error, Result};

/// The statement cache's bound per connection.
const STATEMENT_CACHE: usize = 256;

/// How many SQL texts seen once are remembered (as 64-bit hashes) before the
/// memory is cleared and starts again.
const SEEN_ONCE: usize = 4096;

/// Rows per `FETCH` in [`PgConn::query_until`] inside a transaction.
const CURSOR_BATCH: usize = 256;

type BoxError = Box<dyn std::error::Error + Sync + Send>;

pub(crate) struct PgConn {
    /// `None` only while [`Drop`] hands the client to another thread.
    client: RefCell<Option<postgres::Client>>,
    cache: RefCell<StatementCache>,
    tls: Tls,
    /// The statement now running (0: none); see [`PgCancel::cancel`].
    running: Arc<AtomicU64>,
    next_statement: Cell<u64>,
    /// Open cursors of [`PgConn::query_until`] (their names are numbered).
    cursors: Cell<u32>,
    /// Cancel requests sent to this connection (by any [`PgCancel`]),
    /// counted before each is sent.
    cancels_sent: Arc<AtomicU64>,
    /// Of those, how many a statement is known to have consumed (it failed
    /// with `57014`); never more than `cancels_sent`. See
    /// [`PgConn::settle_cancels`].
    cancels_seen: Cell<u64>,
}

/// The statement [`PgConn::settle_cancels`] runs to take a cancel request
/// still on its way: it waits up to this long for one to arrive, and is
/// stopped by it if one does.
const SETTLE_SQL: &str = "SELECT pg_sleep(1)";

/// [`SETTLE_SQL`] inside a transaction: in a savepoint, undone by
/// [`SETTLE_UNDO_SQL`] when a cancel request stopped it.
const SETTLE_IN_TX_SQL: &str =
    "SAVEPOINT wemailit_settle; SELECT pg_sleep(1); RELEASE SAVEPOINT wemailit_settle";

/// Undoes a stopped [`SETTLE_IN_TX_SQL`].
const SETTLE_UNDO_SQL: &str =
    "ROLLBACK TO SAVEPOINT wemailit_settle; RELEASE SAVEPOINT wemailit_settle";

/// At most this many settling statements per [`PgConn::settle_cancels`].
const SETTLE_TRIES: u32 = 4;

/// Prepared statements by their original (SQLite-style) SQL, least recently
/// used evicted first. Cleared on [`crate::Conn::batch`]; a reconnect starts
/// with an empty one.
///
/// A text enters the cache only the second time it is run: SQL built at run
/// time (`IN (?, ?, ...)` of varying length, formatted-in limits) is then
/// prepared, run and closed again, and never pushes the hot statements out.
/// The texts seen once are remembered as hashes, at most [`SEEN_ONCE`].
#[derive(Default)]
struct StatementCache {
    map: HashMap<String, (postgres::Statement, u64)>,
    tick: u64,
    seen_once: HashSet<u64>,
    hasher: std::collections::hash_map::RandomState,
    /// Statements prepared since the connection opened (cache misses).
    prepared: u64,
}

impl StatementCache {
    fn get(&mut self, sql: &str) -> Option<postgres::Statement> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(sql).map(|(stmt, used)| {
            *used = tick;
            stmt.clone()
        })
    }

    /// True when `sql` was seen before (so it should be cached now).
    fn seen_before(&mut self, sql: &str) -> bool {
        let key = self.hasher.hash_one(sql);
        if self.seen_once.remove(&key) {
            return true;
        }
        if self.seen_once.len() >= SEEN_ONCE {
            self.seen_once.clear();
        }
        self.seen_once.insert(key);
        false
    }

    fn insert(&mut self, sql: String, stmt: postgres::Statement) {
        if self.map.len() >= STATEMENT_CACHE {
            let oldest = self
                .map
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.map.remove(&oldest);
            }
        }
        self.tick += 1;
        self.map.insert(sql, (stmt, self.tick));
    }
}

/// Marks a statement as running for [`PgCancel`] while it lives.
struct Running<'a>(&'a AtomicU64);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

/// The server's message for a statement stopped by `statement_timeout`
/// (PostgreSQL's `ProcessInterrupts`); a cancel request reads "canceling
/// statement due to user request". Both are SQLSTATE 57014.
const STATEMENT_TIMEOUT_MESSAGE: &str = "canceling statement due to statement timeout";

/// True for a 57014 that a statement timeout raised rather than a cancel
/// request. Read from the message, which is only compared here, never kept
/// or shown. A server whose `lc_messages` is not English gives another text:
/// the error then counts as a consumed cancel, as before (a cancel request
/// left uncounted can then still stop a later statement once; see
/// [`crate::PgConfig::with_statement_timeout`]).
fn is_statement_timeout(e: &postgres::Error) -> bool {
    e.as_db_error()
        .is_some_and(|d| d.message() == STATEMENT_TIMEOUT_MESSAGE)
}

/// True when this thread is inside a Tokio runtime, where `postgres` must
/// not run its own runtime (`block_on` panics there).
fn on_runtime_thread() -> bool {
    tokio::runtime::Handle::try_current().is_ok()
}

impl Drop for PgConn {
    /// `postgres::Client`'s own drop closes the connection through its
    /// runtime's `block_on`, which panics on an async runtime thread (and
    /// aborts the process when that thread is already unwinding). There the
    /// client is handed to a short-lived plain thread instead.
    fn drop(&mut self) {
        let Some(client) = self.client.get_mut().take() else {
            return;
        };
        if !on_runtime_thread() {
            drop(client);
            return;
        }
        // If the thread cannot be started, the closure (and the client in
        // it) is dropped here: ManuallyDrop then leaks the socket rather than
        // panic. The server notices the closed process at exit.
        let client = ManuallyDrop::new(client);
        let _ = std::thread::Builder::new()
            .name("wemailit-sql-close".into())
            .spawn(move || drop(ManuallyDrop::into_inner(client)));
    }
}

impl PgConn {
    pub(crate) fn connect(config: &PgConfig) -> Result<Self> {
        if let Some(schema) = config.schema() {
            validate_schema_name(schema)?;
        }
        let (client, tls) = config.open()?;
        let conn = Self {
            client: RefCell::new(Some(client)),
            cache: RefCell::default(),
            tls,
            running: Arc::new(AtomicU64::new(0)),
            next_statement: Cell::new(0),
            cursors: Cell::new(0),
            cancels_sent: Arc::new(AtomicU64::new(0)),
            cancels_seen: Cell::new(0),
        };
        // The placeholder rewriter lexes strings with standard conforming
        // strings on (a backslash is an ordinary character); make sure the
        // server does too, whatever the role or database default says.
        conn.simple("SET standard_conforming_strings = on")?;
        // In the same round trip: the database's encoding. Text is UTF-8 on
        // the client; a database in another encoding (LATIN1, SQL_ASCII)
        // would refuse, or keep wrongly, every character it lacks, so a mail
        // with one would fail its write on every sync.
        let settings = conn
            .client()
            .query_one(
                "SELECT current_setting('standard_conforming_strings'), \
                        current_setting('server_encoding')",
                &[],
            )
            .map_err(|e| conn.error(&e))?;
        if settings.try_get::<_, &str>(0).ok() != Some("on") {
            return Err(Error::Config(
                "the server did not accept standard_conforming_strings = on".into(),
            ));
        }
        let encoding = settings.try_get::<_, &str>(1).unwrap_or_default();
        if encoding != "UTF8" {
            return Err(Error::Config(format!(
                "the database's encoding is {}, not UTF8; WeMailIt needs a database created \
                 with ENCODING 'UTF8' (see docs/install.md)",
                encoding
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(32)
                    .collect::<String>()
            )));
        }
        if let Some(schema) = config.schema() {
            // Validated above: lowercase letters, digits and underscores only.
            conn.simple(&format!("SET search_path = \"{schema}\""))?;
        }
        Ok(conn)
    }

    fn client(&self) -> RefMut<'_, postgres::Client> {
        RefMut::map(self.client.borrow_mut(), |c| {
            c.as_mut()
                .expect("the client is present until the connection drops")
        })
    }

    /// Marks a statement as running until the guard drops.
    fn start(&self) -> Running<'_> {
        let id = self.next_statement.get().wrapping_add(1).max(1);
        self.next_statement.set(id);
        self.running.store(id, Ordering::SeqCst);
        Running(&self.running)
    }

    fn error(&self, e: &postgres::Error) -> Error {
        let closed = self
            .client
            .try_borrow()
            .is_ok_and(|c| c.as_ref().is_none_or(postgres::Client::is_closed));
        let error = Error::from(PgError::new(e, closed));
        if error.sqlstate() == Some("57014") && !is_statement_timeout(e) {
            // A cancel request consumed (the count never passes the requests
            // sent). A statement timeout has the same SQLSTATE but consumes
            // no request: one still on its way must stay counted as pending.
            let seen = self.cancels_seen.get();
            if seen < self.cancels_sent.load(Ordering::SeqCst) {
                self.cancels_seen.set(seen + 1);
            }
        }
        error
    }

    /// True while a cancel request sent to this connection may still be on
    /// its way (no statement is known to have consumed it).
    pub(crate) fn cancel_pending(&self) -> bool {
        self.cancels_sent.load(Ordering::SeqCst) > self.cancels_seen.get()
    }

    /// Takes the cancel requests that may still be on their way, so none can
    /// stop a later statement.
    ///
    /// A cancel request is not tied to a statement: the server stops whatever
    /// runs when it arrives, and `postgres` does not wait for the server to
    /// act on it. One sent for a statement that finished meanwhile can
    /// therefore stop the next one. While one may be on its way this runs
    /// [`SETTLE_SQL`] (never marked as running, so no cancel is aimed at it):
    /// a request that arrives stops it, and is counted; one that reached the
    /// server between statements was ignored there, and the statement waits
    /// its full second before the rest are taken as ignored. Inside a
    /// transaction it runs in a savepoint, so a stopped one leaves the
    /// transaction usable.
    ///
    /// # Errors
    ///
    /// When a settling statement fails otherwise, or (inside a transaction)
    /// the savepoint cannot be undone: the caller then treats the transaction
    /// as failed.
    pub(crate) fn settle_cancels(&self, in_transaction: bool) -> Result<()> {
        let sql = if in_transaction {
            SETTLE_IN_TX_SQL
        } else {
            SETTLE_SQL
        };
        let mut result = Ok(());
        for _ in 0..SETTLE_TRIES {
            if !self.cancel_pending() {
                return Ok(());
            }
            let outcome = self.client().batch_execute(sql);
            match outcome {
                Ok(()) => break,
                Err(e) => {
                    let error = self.error(&e);
                    if error.sqlstate() != Some("57014") {
                        result = Err(error);
                        break;
                    }
                    if in_transaction {
                        let undone = self.client().batch_execute(SETTLE_UNDO_SQL);
                        if let Err(e) = undone {
                            result = Err(self.error(&e));
                            break;
                        }
                    }
                }
            }
        }
        // Waited, or gave up: the rest arrived between statements, where the
        // server ignores them.
        self.cancels_seen
            .set(self.cancels_sent.load(Ordering::SeqCst));
        result
    }

    /// The error for a failed statement; forgets its cached plan when the
    /// server says the plan is stale or gone.
    fn failed(&self, sql: &str, e: &postgres::Error) -> Error {
        let error = self.error(e);
        if matches!(error.sqlstate(), Some("26000" | "0A000")) {
            self.cache.borrow_mut().map.remove(sql);
        }
        error
    }

    fn statement(&self, sql: &str) -> Result<postgres::Statement> {
        if let Some(stmt) = self.cache.borrow_mut().get(sql) {
            return Ok(stmt);
        }
        let rewritten = rewrite::to_dollar(sql)?;
        let prepared = {
            let _running = self.start();
            self.client().prepare(&rewritten.sql)
        };
        let stmt = prepared.map_err(|e| self.error(&e))?;
        let mut cache = self.cache.borrow_mut();
        cache.prepared += 1;
        if cache.seen_before(sql) {
            cache.insert(sql.to_owned(), stmt.clone());
        }
        Ok(stmt)
    }

    fn args<'v>(stmt: &postgres::Statement, values: &[ValueRef<'v>]) -> Result<Vec<PgArg<'v>>> {
        let expected = stmt.params().len();
        if expected != values.len() {
            return Err(Error::ParamCount {
                expected,
                given: values.len(),
            });
        }
        Ok(values.iter().map(|v| PgArg(*v)).collect())
    }

    pub(crate) fn execute(&self, sql: &str, values: &[ValueRef<'_>]) -> Result<u64> {
        let stmt = self.statement(sql)?;
        let args = Self::args(&stmt, values)?;
        let refs: Vec<&(dyn ToSql + Sync)> =
            args.iter().map(|a| a as &(dyn ToSql + Sync)).collect();
        let result = {
            let _running = self.start();
            self.client().execute(&stmt, &refs)
        };
        result.map_err(|e| self.failed(sql, &e))
    }

    pub(crate) fn query(&self, sql: &str, values: &[ValueRef<'_>]) -> Result<Vec<postgres::Row>> {
        let stmt = self.statement(sql)?;
        let args = Self::args(&stmt, values)?;
        let refs: Vec<&(dyn ToSql + Sync)> =
            args.iter().map(|a| a as &(dyn ToSql + Sync)).collect();
        let result = {
            let _running = self.start();
            self.client().query(&stmt, &refs)
        };
        result.map_err(|e| self.failed(sql, &e))
    }

    /// The first row only: the rows are streamed, the first kept and the rest
    /// read and dropped one at a time, so memory stays at one row while an
    /// error in a later row is still seen (it would abort a transaction).
    pub(crate) fn query_first(
        &self,
        sql: &str,
        values: &[ValueRef<'_>],
    ) -> Result<Option<postgres::Row>> {
        let stmt = self.statement(sql)?;
        let args = Self::args(&stmt, values)?;
        let result = {
            let _running = self.start();
            let mut client = self.client();
            let refs = args.iter().map(|a| a as &(dyn ToSql + Sync));
            client.query_raw(&stmt, refs).and_then(|mut rows| {
                let first = rows.next()?;
                // Never poll the stream again once it said None: a finished
                // RowStream answers a further poll with "connection closed".
                if first.is_some() {
                    while rows.next()?.is_some() {}
                }
                Ok(first)
            })
        };
        result.map_err(|e| self.failed(sql, &e))
    }

    /// Runs `f` on rows until it breaks. Inside a transaction a cursor
    /// fetches [`CURSOR_BATCH`] rows at a time and is closed when `f` stops,
    /// so later rows are never computed or sent. Outside one (a cursor needs
    /// a transaction) all rows are fetched first and `f` simply stops being
    /// called. The client is never borrowed while `f` runs, so `f` may use
    /// the connection.
    pub(crate) fn query_until(
        &self,
        sql: &str,
        values: &[ValueRef<'_>],
        in_transaction: bool,
        mut f: impl FnMut(&postgres::Row) -> Result<std::ops::ControlFlow<()>>,
    ) -> Result<()> {
        if !in_transaction {
            for row in &self.query(sql, values)? {
                if f(row)?.is_break() {
                    break;
                }
            }
            return Ok(());
        }
        let depth = self.cursors.get();
        let name = format!("wemailit_cursor_{depth}");
        // Program text only: the cursor name is made here, `sql` is the
        // caller's statement (placeholders bound, never formatted in).
        self.execute(
            &format!("DECLARE {name} NO SCROLL CURSOR FOR {sql}"),
            values,
        )?;
        self.cursors.set(depth + 1);
        let fetch = format!("FETCH {CURSOR_BATCH} FROM {name}");
        // Prepared here for this cursor, never cached: the text is the same
        // for every cursor at this depth, but the columns a FETCH returns are
        // those of the cursor it was prepared against. A cached plan from an
        // earlier cursor would describe another statement's columns.
        // Each result is bound to a local before `self.error` sees it: the
        // client's `RefMut` lives to the end of the statement that borrowed
        // it, and `error` must be able to borrow the client to tell whether
        // the connection closed.
        let result = (|| {
            let prepared = {
                let _running = self.start();
                self.client().prepare(&fetch)
            };
            let stmt = prepared.map_err(|e| self.error(&e))?;
            loop {
                let fetched = {
                    let _running = self.start();
                    self.client().query(&stmt, &[])
                };
                let rows = fetched.map_err(|e| self.error(&e))?;
                for row in &rows {
                    if f(row)?.is_break() {
                        return Ok(());
                    }
                }
                if rows.len() < CURSOR_BATCH {
                    return Ok(());
                }
            }
        })();
        self.cursors.set(depth);
        // A failed statement has aborted the transaction; CLOSE would fail
        // too and changes nothing then.
        let closed = if result.is_ok() {
            self.simple(&format!("CLOSE {name}"))
        } else {
            Ok(())
        };
        result.and(closed)
    }

    /// The simple query protocol: several statements, no parameters.
    pub(crate) fn simple(&self, sql: &str) -> Result<()> {
        let result = {
            let _running = self.start();
            self.client().batch_execute(sql)
        };
        result.map_err(|e| self.error(&e))
    }

    pub(crate) fn clear_cache(&self) {
        self.cache.borrow_mut().map.clear();
    }

    pub(crate) fn cache_len(&self) -> usize {
        self.cache.borrow().map.len()
    }

    pub(crate) fn prepared_count(&self) -> u64 {
        self.cache.borrow().prepared
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.client
            .borrow()
            .as_ref()
            .is_none_or(postgres::Client::is_closed)
    }

    pub(crate) fn cancel_handle(&self) -> PgCancel {
        PgCancel {
            token: self.client().cancel_token(),
            tls: self.tls.clone(),
            running: Arc::clone(&self.running),
            sent: Arc::clone(&self.cancels_sent),
        }
    }
}

/// The PostgreSQL side of [`crate::CancelHandle`].
pub(crate) struct PgCancel {
    token: postgres::CancelToken,
    tls: Tls,
    running: Arc<AtomicU64>,
    /// [`PgConn`]'s count of requests sent.
    sent: Arc<AtomicU64>,
}

impl PgCancel {
    /// Sends a cancel request when a statement is running on the connection
    /// (nothing is sent while it is idle). The request may still arrive
    /// after that statement finished; the connection then takes it before
    /// its next statement ([`PgConn::settle_cancels`]). The request is sent
    /// from a plain thread when called on an async runtime thread, since
    /// `postgres` builds a runtime for it.
    pub(crate) fn cancel(&self) -> Result<()> {
        if self.running.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        self.send()
    }

    /// As [`PgCancel::cancel`], but at most once per statement: nothing is
    /// sent when the running statement is `*last` (the one a request was
    /// already sent for). `*last` becomes the statement a request was sent
    /// for.
    pub(crate) fn cancel_once(&self, last: &mut u64) -> Result<()> {
        let running = self.running.load(Ordering::SeqCst);
        if running == 0 || running == *last {
            return Ok(());
        }
        let result = self.send();
        if result.is_ok() {
            *last = running;
        }
        result
    }

    fn send(&self) -> Result<()> {
        // Counted first: the statement may fail (and be counted as having
        // consumed it) before the request has been sent in full.
        self.sent.fetch_add(1, Ordering::SeqCst);
        let send = || match &self.tls {
            Tls::None => self.token.cancel_query(postgres::NoTls),
            Tls::Rustls(connector) => self.token.cancel_query(connector.clone()),
        };
        let result = if on_runtime_thread() {
            std::thread::scope(|s| s.spawn(send).join())
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        } else {
            send()
        };
        result.map_err(|e| Error::from(PgError::new(&e, false)))
    }
}

// ---------------------------------------------------------------------------
// Binding
// ---------------------------------------------------------------------------

/// One parameter, converted to whatever type the server inferred for its
/// placeholder. Its `Debug` (which tokio-postgres logs at debug level with
/// every statement) shows the kind only, never the value.
struct PgArg<'a>(ValueRef<'a>);

impl fmt::Debug for PgArg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl ToSql for PgArg<'_> {
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> std::result::Result<IsNull, BoxError> {
        bind(self.0, ty, out)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

fn mismatch(value: ValueRef<'_>, ty: &Type) -> BoxError {
    format!(
        "a {} value cannot be bound to PostgreSQL type {}",
        value.kind(),
        ty.name()
    )
    .into()
}

fn is_text(ty: &Type) -> bool {
    [
        Type::TEXT,
        Type::VARCHAR,
        Type::BPCHAR,
        Type::NAME,
        Type::UNKNOWN,
    ]
    .contains(ty)
}

fn bind(
    value: ValueRef<'_>,
    ty: &Type,
    out: &mut BytesMut,
) -> std::result::Result<IsNull, BoxError> {
    match value {
        ValueRef::Null => Ok(IsNull::Yes),
        ValueRef::Integer(i) => bind_int(i, value, ty, out),
        ValueRef::Bool(b) if *ty == Type::BOOL => b.to_sql(ty, out),
        ValueRef::Bool(b) => bind_int(i64::from(b), value, ty, out),
        ValueRef::Real(f) if *ty == Type::FLOAT8 => f.to_sql(ty, out),
        #[allow(clippy::cast_possible_truncation)] // the column is single precision
        ValueRef::Real(f) if *ty == Type::FLOAT4 => (f as f32).to_sql(ty, out),
        ValueRef::Text(s) if is_text(ty) => s.to_sql(ty, out),
        ValueRef::Text(s) if *ty == Type::JSON => {
            out.put_slice(s.as_bytes());
            Ok(IsNull::No)
        }
        ValueRef::Text(s) if *ty == Type::JSONB => {
            out.put_u8(1); // jsonb binary format version
            out.put_slice(s.as_bytes());
            Ok(IsNull::No)
        }
        ValueRef::Blob(b) if *ty == Type::BYTEA => b.to_sql(ty, out),
        ValueRef::IntList(list) if *ty == Type::INT8_ARRAY => list.to_sql(ty, out),
        ValueRef::IntList(list) if *ty == Type::INT4_ARRAY => {
            let narrow = list
                .iter()
                .map(|&i| i32::try_from(i))
                .collect::<std::result::Result<Vec<i32>, _>>()
                .map_err(|_| "integer out of range for PostgreSQL integer")?;
            narrow.to_sql(ty, out)
        }
        other => Err(mismatch(other, ty)),
    }
}

fn bind_int(
    i: i64,
    value: ValueRef<'_>,
    ty: &Type,
    out: &mut BytesMut,
) -> std::result::Result<IsNull, BoxError> {
    if *ty == Type::INT8 {
        i.to_sql(ty, out)
    } else if *ty == Type::INT4 {
        i32::try_from(i)
            .map_err(|_| "integer out of range for PostgreSQL integer")?
            .to_sql(ty, out)
    } else if *ty == Type::INT2 {
        i16::try_from(i)
            .map_err(|_| "integer out of range for PostgreSQL smallint")?
            .to_sql(ty, out)
    } else if *ty == Type::BOOL {
        match i {
            0 => false.to_sql(ty, out),
            1 => true.to_sql(ty, out),
            _ => Err("only 0 or 1 can be bound to a boolean".into()),
        }
    } else if *ty == Type::NUMERIC {
        encode_numeric(i, out);
        Ok(IsNull::No)
    } else if *ty == Type::FLOAT8 {
        #[allow(clippy::cast_precision_loss)] // as PostgreSQL's own int8 -> float8 cast
        (i as f64).to_sql(ty, out)
    } else if *ty == Type::OID {
        Err("integers are never bound to an OID".into())
    } else {
        Err(mismatch(value, ty))
    }
}

/// PostgreSQL's binary `NUMERIC` for an integer: base-10000 digits.
fn encode_numeric(i: i64, out: &mut BytesMut) {
    let mut magnitude = i.unsigned_abs();
    let mut digits = Vec::new();
    while magnitude > 0 {
        // Each digit is below 10000, so it fits an i16.
        digits.push(i16::try_from(magnitude % 10_000).unwrap_or(0));
        magnitude /= 10_000;
    }
    digits.reverse();
    let ndigits = i16::try_from(digits.len()).unwrap_or(0);
    out.put_i16(ndigits);
    out.put_i16(ndigits.saturating_sub(1).max(0)); // weight
    out.put_u16(if i < 0 { 0x4000 } else { 0 });
    out.put_u16(0); // display scale
    for d in digits {
        out.put_i16(d);
    }
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// A column's raw bytes, whatever its type.
struct Raw<'a>(Option<&'a [u8]>);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> std::result::Result<Self, BoxError> {
        Ok(Raw(Some(raw)))
    }

    fn from_sql_null(_: &Type) -> std::result::Result<Self, BoxError> {
        Ok(Raw(None))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

pub(crate) fn column(row: &postgres::Row, index: usize) -> Result<ValueRef<'_>> {
    let fail = |reason: String| Error::Column { index, reason };
    let Some(column) = row.columns().get(index) else {
        return Err(fail("no such column".into()));
    };
    let ty = column.type_();
    let Raw(raw) = row
        .try_get::<_, Raw<'_>>(index)
        .map_err(|_| fail("could not be read".into()))?;
    let Some(raw) = raw else {
        return Ok(ValueRef::Null);
    };
    decode(ty, raw).map_err(|e| fail(format!("PostgreSQL {}: {e}", ty.name())))
}

fn utf8(raw: &[u8]) -> std::result::Result<&str, BoxError> {
    std::str::from_utf8(raw).map_err(|_| "text is not valid UTF-8".into())
}

fn decode<'r>(ty: &Type, raw: &'r [u8]) -> std::result::Result<ValueRef<'r>, BoxError> {
    Ok(if *ty == Type::BOOL {
        ValueRef::Bool(bool::from_sql(ty, raw)?)
    } else if *ty == Type::INT2 {
        ValueRef::Integer(i64::from(i16::from_sql(ty, raw)?))
    } else if *ty == Type::INT4 {
        ValueRef::Integer(i64::from(i32::from_sql(ty, raw)?))
    } else if *ty == Type::INT8 {
        ValueRef::Integer(i64::from_sql(ty, raw)?)
    } else if *ty == Type::OID {
        ValueRef::Integer(i64::from(u32::from_sql(ty, raw)?))
    } else if *ty == Type::FLOAT4 {
        ValueRef::Real(f64::from(f32::from_sql(ty, raw)?))
    } else if *ty == Type::FLOAT8 {
        ValueRef::Real(f64::from_sql(ty, raw)?)
    } else if *ty == Type::NUMERIC {
        decode_numeric(raw)?
    } else if is_text(ty) || *ty == Type::JSON {
        ValueRef::Text(utf8(raw)?)
    } else if *ty == Type::JSONB {
        match raw.split_first() {
            Some((1, rest)) => ValueRef::Text(utf8(rest)?),
            _ => return Err("unknown jsonb format".into()),
        }
    } else if *ty == Type::BYTEA {
        ValueRef::Blob(raw)
    } else {
        return Err("this column type is not supported; cast it in SQL".into());
    })
}

/// Binary `NUMERIC`: an integer when it has no fraction and fits `i64` (what
/// `SUM(bigint)` and `SUM(integer)` give), a float otherwise.
fn decode_numeric(raw: &[u8]) -> std::result::Result<ValueRef<'static>, BoxError> {
    let word =
        |k: usize| -> Option<u16> { Some(u16::from_be_bytes([*raw.get(k)?, *raw.get(k + 1)?])) };
    let bad = || -> BoxError { "invalid numeric".into() };
    let ndigits = usize::from(word(0).ok_or_else(bad)?);
    let weight = i32::from(word(2).ok_or_else(bad)?.cast_signed());
    let sign = word(4).ok_or_else(bad)?;
    if raw.len() != 8 + 2 * ndigits {
        return Err(bad());
    }
    let negative = match sign {
        0x0000 => false,
        0x4000 => true,
        0xC000 => return Ok(ValueRef::Real(f64::NAN)),
        0xD000 => return Ok(ValueRef::Real(f64::INFINITY)),
        0xF000 => return Ok(ValueRef::Real(f64::NEG_INFINITY)),
        _ => return Err(bad()),
    };
    let digits: Vec<u16> = (0..ndigits).filter_map(|k| word(8 + 2 * k)).collect();
    let exponent = |k: usize| weight - i32::try_from(k).unwrap_or(i32::MAX);
    let fractional = digits
        .iter()
        .enumerate()
        .any(|(k, &d)| d != 0 && exponent(k) < 0);

    if !fractional {
        // Horner over the digits down to the units, missing digits being zero.
        let mut value: Option<i128> = Some(0);
        if weight >= 0 {
            for k in 0..=usize::try_from(weight).unwrap_or(usize::MAX) {
                let d = i128::from(digits.get(k).copied().unwrap_or(0));
                value = value
                    .and_then(|v| v.checked_mul(10_000))
                    .and_then(|v| v.checked_add(d));
                if value.is_none() {
                    break;
                }
            }
        }
        if let Some(v) = value
            .map(|v| if negative { -v } else { v })
            .and_then(|v| i64::try_from(v).ok())
        {
            return Ok(ValueRef::Integer(v));
        }
    }
    let mut f = 0.0f64;
    for (k, &d) in digits.iter().enumerate() {
        f += f64::from(d) * 10_000f64.powi(exponent(k));
    }
    Ok(ValueRef::Real(if negative { -f } else { f }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numeric(ndigits: i16, weight: i16, sign: u16, digits: &[i16]) -> Vec<u8> {
        let mut b = BytesMut::new();
        b.put_i16(ndigits);
        b.put_i16(weight);
        b.put_u16(sign);
        b.put_u16(0);
        for d in digits {
            b.put_i16(*d);
        }
        b.to_vec()
    }

    #[test]
    fn numeric_round_trips_integers() {
        for i in [
            0,
            1,
            -1,
            9_999,
            10_000,
            123_456_789,
            -98_765_432_100,
            i64::MAX,
            i64::MIN,
        ] {
            let mut out = BytesMut::new();
            encode_numeric(i, &mut out);
            assert_eq!(decode_numeric(&out).unwrap(), ValueRef::Integer(i), "{i}");
        }
    }

    #[test]
    fn numeric_fractions_and_specials() {
        // 1.5 = digits [1, 5000], weight 0.
        assert_eq!(
            decode_numeric(&numeric(2, 0, 0, &[1, 5000])).unwrap(),
            ValueRef::Real(1.5)
        );
        // 20000 stored as one digit 2 with weight 1 (trailing zero digits dropped).
        assert_eq!(
            decode_numeric(&numeric(1, 1, 0, &[2])).unwrap(),
            ValueRef::Integer(20_000)
        );
        // 10^40 does not fit i64: a float.
        assert!(matches!(
            decode_numeric(&numeric(1, 10, 0, &[1])).unwrap(),
            ValueRef::Real(_)
        ));
        assert!(
            matches!(decode_numeric(&numeric(0, 0, 0xC000, &[])).unwrap(), ValueRef::Real(f) if f.is_nan())
        );
        assert!(decode_numeric(&[0, 1]).is_err());
        assert!(decode_numeric(&numeric(2, 0, 0, &[1])).is_err());
    }

    #[test]
    fn binding_converts_and_range_checks() {
        let mut out = BytesMut::new();
        assert!(bind(ValueRef::Integer(70_000), &Type::INT2, &mut out).is_err());
        assert!(bind(ValueRef::Integer(70_000), &Type::INT4, &mut out).is_ok());
        assert!(bind(
            ValueRef::Integer(i64::from(u32::MAX)),
            &Type::INT4,
            &mut out
        )
        .is_err());
        assert!(bind(
            ValueRef::Integer(i64::from(u32::MAX)),
            &Type::INT8,
            &mut out
        )
        .is_ok());
        assert!(bind(ValueRef::Integer(5), &Type::OID, &mut out).is_err());
        assert!(bind(ValueRef::Integer(1), &Type::BOOL, &mut out).is_ok());
        assert!(bind(ValueRef::Integer(2), &Type::BOOL, &mut out).is_err());
        assert!(bind(ValueRef::Bool(true), &Type::INT2, &mut out).is_ok());
        assert!(bind(ValueRef::Text("x"), &Type::INT8, &mut out).is_err());
        assert!(bind(ValueRef::Integer(1), &Type::TEXT, &mut out).is_err());
        assert!(bind(ValueRef::Blob(b"x"), &Type::TEXT, &mut out).is_err());
        assert!(bind(
            ValueRef::IntList(&[1, 1 << 40]),
            &Type::INT4_ARRAY,
            &mut out
        )
        .is_err());
        assert!(bind(
            ValueRef::IntList(&[1, 1 << 40]),
            &Type::INT8_ARRAY,
            &mut out
        )
        .is_ok());
    }

    #[test]
    fn binding_errors_never_contain_values() {
        let mut out = BytesMut::new();
        let e = bind(ValueRef::Text("secret@example.org"), &Type::INT8, &mut out)
            .err()
            .unwrap();
        assert_eq!(
            e.to_string(),
            "a text value cannot be bound to PostgreSQL type int8"
        );
        let e = bind(ValueRef::Integer(987_654_321_987), &Type::INT4, &mut out)
            .err()
            .unwrap();
        assert!(!e.to_string().contains("987654321987"));
        assert_eq!(
            format!("{:?}", PgArg(ValueRef::Text("hunter2"))),
            "Text(7 bytes)"
        );
    }

    /// Security review L11: a statement timeout (57014 too) does not count as
    /// the cancel request still on its way; a cancel request does.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_statement_timeout_is_not_taken_for_a_cancel_request() {
        let Some(db) = crate::testing::TestDb::or_skip("timeout_not_cancel") else {
            return;
        };
        let pc = PgConn::connect(&db.config()).unwrap();
        // A cancel request on its way (counted when sent).
        pc.cancels_sent.store(1, Ordering::SeqCst);
        pc.simple("SET statement_timeout = 50").unwrap();
        let err = pc.simple("SELECT pg_sleep(2)").unwrap_err();
        assert_eq!(err.sqlstate(), Some("57014"), "{err}");
        assert!(
            pc.cancel_pending(),
            "a statement timeout consumed no request"
        );
        pc.simple("SET statement_timeout = 0").unwrap();
        // A cancel request (the backend cancels itself) is taken as one.
        let err = pc
            .simple("SELECT pg_cancel_backend(pg_backend_pid()), pg_sleep(5)")
            .unwrap_err();
        assert_eq!(err.sqlstate(), Some("57014"), "{err}");
        assert!(!pc.cancel_pending());
    }

    /// Security review A-L4: a database not in UTF8 is refused at connect,
    /// with a message that says so. Needs a role that may create databases
    /// (the test server's `postgres`); skipped otherwise, and failed instead
    /// with `WEMAILIT_REQUIRE_PG=1`.
    #[test]
    fn a_database_not_in_utf8_is_refused() {
        /// Drops the database however the test ends.
        struct DropDatabase<'a>(&'a PgConn, &'a str);
        impl Drop for DropDatabase<'_> {
            fn drop(&mut self) {
                let _ = self
                    .0
                    .simple(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.1));
            }
        }
        let Some(db) = crate::testing::TestDb::or_skip("latin1_refused") else {
            return;
        };
        let name = format!(
            "wemailit_latin1_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() % 1_000_000_000)
        );
        let admin = PgConn::connect(db.base()).unwrap();
        // From `template0` (whose encoding may differ from the server's), with
        // the libc "C" locale, which goes with any encoding: a server whose
        // default is the builtin provider's "C.UTF-8" (as `initdb` of
        // PostgreSQL 18 can make it) refuses LATIN1 with that one (42809).
        if let Err(e) = admin.simple(&format!(
            "CREATE DATABASE {name} TEMPLATE template0 ENCODING 'LATIN1' \
             LOCALE_PROVIDER libc LOCALE 'C'"
        )) {
            assert!(
                !crate::testing::required(),
                "a_database_not_in_utf8_is_refused: cannot create a LATIN1 database: {e}"
            );
            eprintln!("SKIPPED a_database_not_in_utf8_is_refused: cannot create one: {e}");
            return;
        }
        let dropped = DropDatabase(&admin, &name);
        let refused = PgConn::connect(&db.base().clone().with_database(&name));
        let err = refused.err().expect("a LATIN1 database is refused");
        assert!(err.to_string().contains("LATIN1, not UTF8"), "{err}");
        drop(dropped);
        let left: i64 = admin
            .client()
            .query_one(
                "SELECT COUNT(*) FROM pg_database WHERE datname = $1",
                &[&name],
            )
            .unwrap()
            .get(0);
        assert_eq!(left, 0, "the LATIN1 database is dropped");
        // A UTF8 database (the test one) is taken.
        PgConn::connect(&db.config()).unwrap();
    }

    #[test]
    fn jsonb_is_written_with_its_version_byte() {
        let mut out = BytesMut::new();
        bind(ValueRef::Text("{}"), &Type::JSONB, &mut out).unwrap();
        assert_eq!(&out[..], b"\x01{}");
        assert_eq!(
            decode(&Type::JSONB, b"\x01{}").unwrap(),
            ValueRef::Text("{}")
        );
    }
}
