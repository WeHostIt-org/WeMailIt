//! Errors, their classes, and rendering that never leaks values.

use crate::rewrite::RewriteError;

/// The result type of this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A database error.
///
/// Neither `Display` nor `Debug` ever contains a parameter or column value,
/// or PostgreSQL's message, `DETAIL`, `HINT` or `WHERE` text (see
/// [`PgError`]).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// `query_row` found no row (use `query_opt` when none is fine).
    #[error("the query returned no rows")]
    NoRows,
    /// A parameter could not be bound (1-based position).
    #[error("parameter {index}: {reason}")]
    Param {
        /// The 1-based position.
        index: usize,
        /// Why (no value).
        reason: &'static str,
    },
    /// The statement takes a different number of parameters.
    #[error("the statement takes {expected} parameters, {given} were given")]
    ParamCount {
        /// What the statement takes.
        expected: usize,
        /// What was passed.
        given: usize,
    },
    /// A column could not be read into the Rust type (0-based position).
    #[error("column {index}: {reason}")]
    Column {
        /// The 0-based position.
        index: usize,
        /// Why (kinds and type names only).
        reason: String,
    },
    /// The SQL's placeholders could not be rewritten for PostgreSQL.
    #[error("SQL placeholders: {0}")]
    Placeholder(#[from] RewriteError),
    /// A transaction was begun while another is open on the connection.
    #[error("a transaction is already open on this connection")]
    NestedTransaction,
    /// A statement in the transaction (or savepoint) failed, so it was
    /// rolled back instead of committed. PostgreSQL cannot continue a
    /// transaction after a failed statement; this crate applies the same
    /// rule on SQLite. Run a statement that may fail inside
    /// [`crate::Tx::savepoint`] to keep the rest.
    #[error(
        "a statement in this transaction failed, so it was rolled back; \
         use a savepoint for a statement that may fail"
    )]
    TransactionAborted,
    /// Bad configuration (database URL, password file, schema name, TLS).
    /// The text never contains the password or the URL.
    #[error("database configuration: {0}")]
    Config(String),
    /// SQLite failed. Rendered without the SQL text and without SQLite's
    /// message (which can quote input, for example an FTS5 query); see
    /// [`SqliteError`].
    #[error("{0}")]
    Sqlite(SqliteError),
    /// PostgreSQL failed.
    #[cfg(feature = "postgres")]
    #[error("{0}")]
    Pg(Box<PgError>),
}

#[cfg(feature = "postgres")]
impl From<PgError> for Error {
    fn from(e: PgError) -> Self {
        Self::Pg(Box::new(e))
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(SqliteError(e))
    }
}

/// A SQLite failure, rendered without values.
///
/// `Display` and `Debug` show SQLite's result code and its name. They never
/// show the SQL text (rusqlite puts the whole statement into a syntax error)
/// or SQLite's message, which can quote bound input (`fts5: syntax error
/// near "..."`). The one exception is the message of a constraint failure
/// (`UNIQUE constraint failed: people.email`), which names schema objects
/// only. The rusqlite error itself is available through
/// [`SqliteError::as_rusqlite`], for code that needs it and knows the
/// message is safe to show.
pub struct SqliteError(pub(crate) rusqlite::Error);

impl SqliteError {
    /// The rusqlite error underneath (its `Display` may contain SQL text and
    /// input; do not log it).
    pub fn as_rusqlite(&self) -> &rusqlite::Error {
        &self.0
    }

    /// The rusqlite error underneath, by value.
    pub fn into_rusqlite(self) -> rusqlite::Error {
        self.0
    }

    /// SQLite's primary result code, for failures that come from SQLite.
    pub fn code(&self) -> Option<rusqlite::ErrorCode> {
        self.0.sqlite_error_code()
    }
}

/// Constraint messages SQLite builds from schema names only.
const SAFE_CONSTRAINT_MESSAGES: [&str; 4] = [
    "UNIQUE constraint failed: ",
    "NOT NULL constraint failed: ",
    "CHECK constraint failed: ",
    "FOREIGN KEY constraint failed",
];

impl std::fmt::Display for SqliteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use rusqlite::Error as E;
        match &self.0 {
            E::SqliteFailure(e, msg) => {
                write!(f, "SQLite error {} ({:?})", e.extended_code, e.code)?;
                if let Some(msg) = msg {
                    if e.code == rusqlite::ErrorCode::ConstraintViolation
                        && SAFE_CONSTRAINT_MESSAGES.iter().any(|p| msg.starts_with(p))
                    {
                        write!(f, ": {msg}")?;
                    }
                }
                Ok(())
            }
            E::SqlInputError { error, offset, .. } => write!(
                f,
                "SQLite error {} ({:?}): invalid SQL at byte {offset}",
                error.extended_code, error.code
            ),
            // These texts are fixed or carry counts and positions only.
            e @ (E::ExecuteReturnedResults
            | E::QueryReturnedNoRows
            | E::QueryReturnedMoreThanOneRow
            | E::InvalidColumnIndex(_)
            | E::StatementChangedRows(_)
            | E::InvalidParameterCount(..)
            | E::MultipleStatement
            | E::InvalidQuery
            | E::Empty
            | E::SqliteSingleThreadedMode) => write!(f, "SQLite: {e}"),
            E::InvalidColumnName(_) => f.write_str("SQLite: no such column name"),
            E::InvalidParameterName(_) => f.write_str("SQLite: invalid parameter name"),
            E::InvalidPath(_) => f.write_str("SQLite: invalid database path"),
            E::NulError(_) => f.write_str("SQLite: a string contains a NUL character"),
            _ => f.write_str("SQLite client error"),
        }
    }
}

impl std::fmt::Debug for SqliteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SqliteError")
            .field(&format_args!("{self}"))
            .finish()
    }
}

impl std::error::Error for SqliteError {}

/// What kind of failure an [`Error`] is, for retry and status decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// The connection is gone (PostgreSQL class 08, administrator or crash
    /// shutdown 57P01-57P03, or a closed client). Drop the connection and
    /// open a new one.
    ConnectionLost,
    /// The statement was cancelled or hit its statement timeout
    /// (PostgreSQL 57014; SQLite interrupt).
    Cancelled,
    /// A serialization failure or deadlock (40001, 40P01): retry the
    /// transaction.
    Serialization,
    /// A constraint was violated (class 23; SQLite constraint errors).
    Constraint,
    /// A lock could not be taken (55P03, which includes `lock_timeout`;
    /// SQLite busy or locked).
    Busy,
    /// `query_row` found no row.
    NoRows,
    /// A parameter value could not be bound: out of range, or text with a
    /// NUL character ([`Error::Param`]; PostgreSQL 22021, 22P05). Retrying
    /// the same value fails again.
    InvalidInput,
    /// A write in a read-only transaction ([`crate::Conn::read`]; PostgreSQL
    /// 25006, SQLite `SQLITE_READONLY`).
    ReadOnly,
    /// Anything else.
    Other,
}

impl Error {
    /// The class of this error.
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::NoRows => ErrorClass::NoRows,
            Self::Param { .. } => ErrorClass::InvalidInput,
            Self::Sqlite(e) => match e.code() {
                Some(rusqlite::ErrorCode::ConstraintViolation) => ErrorClass::Constraint,
                Some(rusqlite::ErrorCode::OperationInterrupted) => ErrorClass::Cancelled,
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                    ErrorClass::Busy
                }
                Some(rusqlite::ErrorCode::ReadOnly) => ErrorClass::ReadOnly,
                _ if matches!(e.0, rusqlite::Error::QueryReturnedNoRows) => ErrorClass::NoRows,
                _ => ErrorClass::Other,
            },
            #[cfg(feature = "postgres")]
            Self::Pg(e) => e.class(),
            _ => ErrorClass::Other,
        }
    }

    /// True for an error the database itself raised for a statement, which
    /// on PostgreSQL aborts the open transaction. Client-side refusals
    /// (binding, placeholders, parameter counts, conversions of read values)
    /// never reach the server and do not count.
    pub(crate) fn aborts_transaction(&self) -> bool {
        match self {
            Self::Sqlite(e) => matches!(
                e.0,
                rusqlite::Error::SqliteFailure(..) | rusqlite::Error::SqlInputError { .. }
            ),
            #[cfg(feature = "postgres")]
            Self::Pg(e) => e.closed || e.client.is_none(),
            _ => false,
        }
    }

    /// True when the connection is gone ([`ErrorClass::ConnectionLost`]).
    pub fn is_connection_lost(&self) -> bool {
        self.class() == ErrorClass::ConnectionLost
    }

    /// True for a cancelled or timed-out statement.
    pub fn is_cancelled(&self) -> bool {
        self.class() == ErrorClass::Cancelled
    }

    /// True for a constraint violation.
    pub fn is_constraint(&self) -> bool {
        self.class() == ErrorClass::Constraint
    }

    /// The PostgreSQL SQLSTATE, if this is a PostgreSQL server error.
    pub fn sqlstate(&self) -> Option<&str> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Pg(e) => e.code.as_deref(),
            _ => None,
        }
    }

    /// The violated constraint's name, where the back end reports it
    /// (PostgreSQL only).
    pub fn constraint(&self) -> Option<&str> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Pg(e) => e.constraint.as_deref(),
            _ => None,
        }
    }
}

/// Lets `query_row(...).optional()` keep working where store code used
/// rusqlite's `OptionalExtension`.
pub trait OptionalExt<T> {
    /// `Err(NoRows)` becomes `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Any other error.
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExt<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(Error::NoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// A PostgreSQL failure, reduced to what is safe to log and show.
///
/// It keeps the SQLSTATE and the names of the schema objects involved
/// (schema, table, column, constraint, data type), never PostgreSQL's
/// message, `DETAIL` (which repeats key values such as addresses or token
/// hashes), `HINT` or `WHERE`. Client-side failures (I/O, TLS, protocol)
/// keep the client library's description, which names no values (parameter
/// conversion failures carry this crate's own reasons).
#[cfg(feature = "postgres")]
#[derive(Debug, Clone)]
pub struct PgError {
    pub(crate) code: Option<String>,
    pub(crate) schema: Option<String>,
    pub(crate) table: Option<String>,
    pub(crate) column: Option<String>,
    pub(crate) constraint: Option<String>,
    pub(crate) datatype: Option<String>,
    pub(crate) closed: bool,
    pub(crate) client: Option<String>,
}

#[cfg(feature = "postgres")]
impl PgError {
    /// Reduces a `postgres::Error`. `closed` says whether the client is
    /// closed after it (an I/O failure closes it).
    pub(crate) fn new(e: &postgres::Error, closed: bool) -> Self {
        if let Some(db) = e.as_db_error() {
            Self {
                code: Some(db.code().code().to_owned()),
                schema: db.schema().map(str::to_owned),
                table: db.table().map(str::to_owned),
                column: db.column().map(str::to_owned),
                constraint: db.constraint().map(str::to_owned),
                datatype: db.datatype().map(str::to_owned),
                closed: closed || e.is_closed(),
                client: None,
            }
        } else {
            // The client's description and its causes (I/O, TLS, or this
            // crate's own parameter conversion reasons), none of which carry
            // values.
            let mut client = e.to_string();
            let mut source = std::error::Error::source(e);
            while let Some(cause) = source {
                let text = cause.to_string();
                if !client.contains(&text) {
                    client.push_str(": ");
                    client.push_str(&text);
                }
                source = cause.source();
            }
            Self {
                code: e.code().map(|c| c.code().to_owned()),
                schema: None,
                table: None,
                column: None,
                constraint: None,
                datatype: None,
                closed: closed || e.is_closed(),
                client: Some(client),
            }
        }
    }

    /// The SQLSTATE, for server errors.
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// The table named by the server, if any.
    pub fn table(&self) -> Option<&str> {
        self.table.as_deref()
    }

    /// The column named by the server, if any.
    pub fn column(&self) -> Option<&str> {
        self.column.as_deref()
    }

    /// The constraint named by the server, if any.
    pub fn constraint(&self) -> Option<&str> {
        self.constraint.as_deref()
    }

    /// The class of this failure.
    pub fn class(&self) -> ErrorClass {
        let code = self.code.as_deref().unwrap_or("");
        if self.closed || code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03") {
            ErrorClass::ConnectionLost
        } else if code == "57014" {
            ErrorClass::Cancelled
        } else if matches!(code, "40001" | "40P01") {
            ErrorClass::Serialization
        } else if code.starts_with("23") {
            ErrorClass::Constraint
        } else if code == "55P03" {
            ErrorClass::Busy
        } else if matches!(code, "22021" | "22P05") {
            ErrorClass::InvalidInput
        } else if code == "25006" {
            ErrorClass::ReadOnly
        } else {
            ErrorClass::Other
        }
    }
}

/// A short English name for a SQLSTATE (exact codes first, then classes).
#[cfg(feature = "postgres")]
fn sqlstate_name(code: &str) -> &'static str {
    match code {
        "23505" => "unique violation",
        "23503" => "foreign key violation",
        "23502" => "not-null violation",
        "23514" => "check violation",
        "23P01" => "exclusion violation",
        "40001" => "serialization failure",
        "40P01" => "deadlock detected",
        "57014" => "query cancelled",
        "57P01" => "administrator shutdown",
        "57P02" => "crash shutdown",
        "57P03" => "cannot connect now",
        "55P03" => "lock not available",
        "53300" => "too many connections",
        "28P01" => "invalid password",
        "28000" => "invalid authorization",
        "3D000" => "database does not exist",
        "3F000" => "schema does not exist",
        "42P01" => "undefined table",
        "42703" => "undefined column",
        "42883" => "undefined function",
        "42601" => "syntax error",
        "42804" => "datatype mismatch",
        "42P18" => "indeterminate datatype",
        "42501" => "insufficient privilege",
        "22P02" => "invalid text representation",
        "22003" => "numeric value out of range",
        "22001" => "string data too long",
        "22021" => "character not in repertoire",
        "25P02" => "in failed transaction",
        "25006" => "read-only transaction",
        "0A000" => "feature not supported",
        "26000" => "invalid prepared statement name",
        _ => match code.get(..2).unwrap_or("") {
            "08" => "connection exception",
            "22" => "data exception",
            "23" => "integrity constraint violation",
            "25" => "invalid transaction state",
            "28" => "invalid authorization",
            "40" => "transaction rollback",
            "42" => "syntax error or access rule violation",
            "53" => "insufficient resources",
            "54" => "program limit exceeded",
            "55" => "object not in prerequisite state",
            "57" => "operator intervention",
            "58" => "system error",
            "XX" => "internal error",
            _ => "error",
        },
    }
}

#[cfg(feature = "postgres")]
impl std::fmt::Display for PgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.code, &self.client) {
            (Some(code), None) => {
                write!(f, "PostgreSQL error {code} ({})", sqlstate_name(code))?;
                let named = [
                    ("schema", &self.schema),
                    ("table", &self.table),
                    ("column", &self.column),
                    ("constraint", &self.constraint),
                    ("type", &self.datatype),
                ];
                for (what, name) in named {
                    if let Some(name) = name {
                        write!(f, ", {what} {name:?}")?;
                    }
                }
                Ok(())
            }
            (_, Some(client)) => write!(f, "PostgreSQL client: {client}"),
            (None, None) => f.write_str("PostgreSQL error"),
        }
    }
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use super::*;

    fn server(code: &str) -> PgError {
        PgError {
            code: Some(code.into()),
            schema: Some("t1_mail".into()),
            table: Some("users".into()),
            column: None,
            constraint: Some("users_email_key".into()),
            datatype: None,
            closed: false,
            client: None,
        }
    }

    #[test]
    fn classes() {
        assert_eq!(server("23505").class(), ErrorClass::Constraint);
        assert_eq!(server("23503").class(), ErrorClass::Constraint);
        assert_eq!(server("57014").class(), ErrorClass::Cancelled);
        assert_eq!(server("40001").class(), ErrorClass::Serialization);
        assert_eq!(server("40P01").class(), ErrorClass::Serialization);
        assert_eq!(server("08006").class(), ErrorClass::ConnectionLost);
        assert_eq!(server("57P01").class(), ErrorClass::ConnectionLost);
        assert_eq!(server("55P03").class(), ErrorClass::Busy);
        assert_eq!(server("42P01").class(), ErrorClass::Other);
        let mut closed = server("XX000");
        closed.closed = true;
        assert_eq!(closed.class(), ErrorClass::ConnectionLost);
    }

    #[test]
    fn rendering_names_objects_only() {
        assert_eq!(
            server("23505").to_string(),
            r#"PostgreSQL error 23505 (unique violation), schema "t1_mail", table "users", constraint "users_email_key""#
        );
        assert_eq!(
            Error::from(server("99ZZZ")).to_string(),
            r#"PostgreSQL error 99ZZZ (error), schema "t1_mail", table "users", constraint "users_email_key""#
        );
        assert_eq!(sqlstate_name("22P05"), "data exception");
    }
}

#[cfg(test)]
mod sqlite_tests {
    use super::*;

    #[test]
    fn sqlite_errors_render_without_sql_or_input() {
        // L7 (security review): rusqlite puts the whole SQL into a syntax
        // error, and FTS5 quotes the bound query in its message.
        let c = rusqlite::Connection::open_in_memory().unwrap();
        let e = Error::from(c.prepare("SELEC 'secret-literal' FROM t").err().unwrap());
        let shown = format!("{e} {e:?}");
        assert!(!shown.contains("secret-literal"), "{shown}");
        assert!(shown.contains("SQLite error 1"), "{shown}");

        c.execute_batch("CREATE VIRTUAL TABLE f USING fts5(body)")
            .unwrap();
        let e = Error::from(
            c.query_row(
                "SELECT count(*) FROM f WHERE f MATCH ?1",
                ["\"secret-query"],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_err(),
        );
        let shown = format!("{e} {e:?}");
        assert!(!shown.contains("secret-query"), "{shown}");

        // Constraint messages name schema objects only and are kept.
        c.execute_batch("CREATE TABLE u (email TEXT UNIQUE); INSERT INTO u VALUES ('a@x')")
            .unwrap();
        let e = Error::from(c.execute("INSERT INTO u VALUES (?1)", ["a@x"]).unwrap_err());
        assert_eq!(e.class(), ErrorClass::Constraint);
        assert_eq!(
            e.to_string(),
            "SQLite error 2067 (ConstraintViolation): UNIQUE constraint failed: u.email"
        );
    }

    #[test]
    fn optional_maps_no_rows_only() {
        assert_eq!(Err::<i32, _>(Error::NoRows).optional().unwrap(), None);
        assert_eq!(Ok::<i32, Error>(3).optional().unwrap(), Some(3));
        assert!(Err::<i32, _>(Error::NestedTransaction).optional().is_err());
    }
}
