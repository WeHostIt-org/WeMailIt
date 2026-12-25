//! The server database: one PostgreSQL schema (`server` by default) in the
//! database the mail store also uses, which keeps its own schema. All SQL lives in
//! this module; the tables are made by [`crate::store_pg_schema`]. (The old SQLite
//! file `<data dir>/server.db` is described by [`crate::legacy_sqlite`].)
//!
//! Tables:
//!
//! | Table | Contents |
//! |---|---|
//! | `setup_state` | One row: hash of the current setup code, wrong attempts, when setup completed |
//! | `setup_sessions` | Hashes of setup-session tokens and their expiry |
//! | `users` | People: public id, email, name, role, disabled, two-step set-up asked, last two-step reset, provisional (an added person whose first single sign-on waits for its second step: not a person yet, deleted if that sign-in is abandoned) |
//! | `password_credentials` | Argon2id PHC strings, one per user with a local password; `stopped_at` / `stopped_by` while an administrator's password link stopped it (the hash is kept, it does not work) |
//! | `account_password_links` | Reset WeMailIt Password links: SHA-256 of the token (never the token), person, who made it, 24-hour expiry, used (when, address, browser label), withdrawn (when, by whom, why), notice seen; one open per person (see [`password_links`]) |
//! | `sessions` | Hashes of session tokens, opaque id, kind, sign-in method, second step, browser label, created / last seen / absolute expiry, "Confirm It Is You" until |
//! | `server_settings` | One row: default language and theme |
//! | `mail_server` | One row when a mail server is configured |
//! | `sign_in_methods` | One row per method with its settings as JSON |
//! | `sso_providers` | `OpenID` Connect providers (client secrets are in `encrypted_secrets`) |
//! | `sso_identities` | Links of a provider's (issuer, client id, subject) to a person; never matched by email |
//! | `sso_relink_allowances` | An administrator's one-time, 7-day permission for one person whose link to the provider was removed to be linked again (by the verified `email` claim), under the provider's issuer and client id at the time |
//! | `sso_invitations` | People an administrator added for a provider who have not signed in yet (7 days, once), claimed by a provisional person while its first sign-in waits for the second step |
//! | `sso_removed_identities` | The (provider, issuer, client id, subject) of links an administrator removed, so "Create An Account Automatically" does not make them new people; cleared by a new link of the identity (including a used re-link permission) or removing the provider |
//! | `sso_link_history` | Per person and provider: last sign-in, when the link was removed, when a re-link was cancelled and by whom |
//! | `encrypted_secrets` | AES-256-GCM ciphertexts by slot name, with key id and nonce |
//! | `mail_secrets` | Mail account passwords: AES-256-GCM ciphertexts by (owner, account, kind), tied to a user |
//! | `pending_sign_ins` | Hashes of pending sign-in tokens (password accepted, second step not done), stage, expiry, and a single sign-on re-link made only when the second step is done |
//! | `two_step_credentials` | Authenticator secrets: AES-256-GCM ciphertexts (slot bound to the person), last accepted time step |
//! | `two_step_pending_secrets` | Unconfirmed authenticator secrets (sealed), owned by one session or pending sign-in, with expiry |
//! | `recovery_codes` | HMAC-SHA256 of each unused recovery code (keyed, per person); never the codes |
//! | `trusted_browsers` | Hashes of trusted-browser tokens, owner, label, 30-day expiry |
//! | `two_step_settings` | One row: ask after Mailbox Login / single sign-on, trusted browsers allowed |
//! | `audit_log` | Security-relevant events; never contains secrets; capped by [`AuditLimits`] |
//! | `mail_sync_choices` | Per person: how often their mail syncs by itself (Settings → Mail: `every5`, `every15`, `every30`, `manual`); no row is the default, `every5` |
//! | `person_states` | Per person: last active, WeMailIt sign-in blocked (when, by whom), what WeMailIt last did to their mailbox sign-in in Mailcow (see [`people`]) |
//! | `devices` | Linked desktop apps: SHA-256 of the device token, name, platform, version, mail account count, check-ins, lock and unlink (never deleted) |
//! | `device_link_requests` | A desktop app's request to be linked or signed in again: SHA-256 of its poll token, approval by a signed-in person, 10-minute expiry |
//! | `mail_tags` | Per person: their tags on mail (name, colour, the fixed IMAP keyword); a tag removed from the list keeps its row with `removed_at` (never deleted; see [`tags`]) |
//!
//! Times are integer Unix seconds (`BIGINT`), hashes and ciphertexts `BYTEA`, flags
//! `BOOLEAN`. Secrets in this schema are hashes, HMACs or AES-256-GCM ciphertexts;
//! PostgreSQL has no `secure_delete`, so a deleted row's bytes stay in the table
//! file until vacuum reuses the space (the reason nothing here stores a secret in
//! the clear).
//!
//! # Concurrency
//!
//! The server holds one connection behind a mutex, so the statements of one
//! [`Db::call`] never interleave with another's in this process. Every write that
//! reads and then decides runs in [`write_tx`], which also takes a PostgreSQL
//! advisory lock per schema: other processes using the same schema (the
//! `reset-two-step` command, a second server by mistake) wait for it, as they
//! waited for SQLite's write lock before.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use utoipa::ToSchema;
use wemailit_sql::{params, Conn, OptionalExt, PgConfig, Row, Tx};

use crate::crypto::{Sealed, SECRET_ALGORITHM};
use crate::settings::{
    Endpoint, GeneralSettings, LocalAccountsSettings, MailAccess, MailServer, MailboxLoginSettings,
    NewPeoplePolicy, SsoProviderType,
};
use crate::store_pg_schema::PG_MIGRATIONS;

pub mod links;
pub mod passkeys;
pub mod password_links;
pub mod people;
pub mod shared_mailboxes;
pub mod sso_mail;
pub mod tags;

/// The schema the server uses when none is configured.
pub const DEFAULT_SCHEMA: &str = "server";

/// Limits on the audit log, applied whenever an entry is written and at start-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditLimits {
    /// At most this many entries are kept (the oldest are deleted). Entries from
    /// anonymous requests may use at most half of them.
    pub max_rows: u32,
    /// Entries older than this many days are deleted. 0 keeps entries until
    /// `max_rows` pushes them out.
    pub retention_days: u32,
}

impl Default for AuditLimits {
    fn default() -> Self {
        Self {
            max_rows: 100_000,
            retention_days: 365,
        }
    }
}

/// The actor recorded for events caused by requests without a session. What the
/// request named (for example the email address typed) goes into `details.target`,
/// cleaned and shortened.
pub const ANONYMOUS_ACTOR: &str = "anonymous";

/// Anonymous events with the same action and target within this many seconds are
/// merged into one entry with a `count`.
pub const AUDIT_COALESCE_SECONDS: i64 = 15 * 60;

/// How long the server's own connection waits for a row lock or the schema's
/// write lock ([`write_tx`]) before the call fails as busy. The server's write
/// transactions hold the write lock for milliseconds; only another process
/// (the `reset-two-step` command, a second server by mistake, or a hostile
/// session holding the advisory key) can hold it longer, and every request of
/// this server queues behind the one waiting call. 5 s is what SQLite's
/// `busy_timeout` was for the same lock. Migrations at start wait
/// [`wemailit_sql::DEFAULT_LOCK_TIMEOUT`] instead (several servers starting at
/// once take turns), and so does the `reset-two-step` command (it waits for the
/// running server, which never holds the lock long).
pub const SERVER_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// PostgreSQL ends a session of this server that sits idle inside a transaction
/// for longer (the server never does on purpose), which releases its locks if
/// the process hangs or is cut off mid-transaction.
pub const IDLE_IN_TRANSACTION_TIMEOUT: Duration = Duration::from_secs(60);

/// How long [`Db::call`] waits for its turn on the connection before failing as
/// busy. While the database is slow or unreachable the requests wait here as
/// futures, never as blocking-pool threads.
pub const CALL_WAIT: Duration = Duration::from_secs(15);

/// After a failed connect, calls fail at once for this long instead of each
/// trying (and waiting up to the connect timeout) again.
pub const CONNECT_BACKOFF: Duration = Duration::from_secs(2);

/// A connection unused for this long is checked with `SELECT 1` before the
/// next call uses it, so the first request after a database restart gets a new
/// connection instead of an error.
const IDLE_CHECK: Duration = Duration::from_secs(10);

/// The server database cannot take the call now. Inside an [`anyhow::Error`]
/// (find it with `downcast_ref`); the API answers it `503 server_busy` (see
/// `AppError::calm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseUnavailable {
    /// The wait for the connection passed [`CALL_WAIT`].
    Busy,
    /// A connect failed less than [`CONNECT_BACKOFF`] ago.
    Unreachable,
}

impl std::fmt::Display for DatabaseUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "the server database is busy; try again in a moment",
            Self::Unreachable => "the server database cannot be reached; try again in a moment",
        })
    }
}

impl std::error::Error for DatabaseUnavailable {}

/// Shared handle to the database: one PostgreSQL connection behind a mutex (the
/// server's write volume is tiny). SQL runs on Tokio's blocking pool, never on an
/// async worker thread; async callers first wait for their turn as futures
/// (at most [`CALL_WAIT`]), so a slow database never fills the blocking pool. A
/// connection that broke (the database restarted, a rollback could not be
/// confirmed, a call panicked or left a transaction open) is replaced at the
/// next call, and the schema version is checked again on the new one.
#[derive(Clone)]
pub struct Db {
    inner: Arc<DbInner>,
}

struct DbInner {
    conn: Mutex<Slot>,
    /// One permit: [`Db::call`] takes it before it takes a blocking thread.
    gate: Arc<tokio::sync::Semaphore>,
    config: PgConfig,
    audit_limits: AuditLimits,
}

/// The connection and what [`DbInner::run`] knows about it.
#[derive(Default)]
struct Slot {
    conn: Option<Conn>,
    /// When the connection was last used.
    used: Option<Instant>,
    /// Calls fail at once until then (a connect failed).
    retry_at: Option<Instant>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Db")
    }
}

/// The server's settings for its own connection: [`SERVER_LOCK_TIMEOUT`] and
/// [`IDLE_IN_TRANSACTION_TIMEOUT`].
fn server_config(config: &PgConfig) -> PgConfig {
    config
        .clone()
        .with_lock_timeout(Some(SERVER_LOCK_TIMEOUT))
        .with_idle_in_transaction_timeout(Some(IDLE_IN_TRANSACTION_TIMEOUT))
}

impl Db {
    /// Connects to the server's schema (`config` must name one), creating and
    /// migrating it as needed.
    ///
    /// # Errors
    ///
    /// Database errors, no schema in `config`, or a schema newer than this server.
    pub fn open(config: &PgConfig) -> Result<Self> {
        Self::open_with(config, AuditLimits::default())
    }

    /// [`Db::open`] with explicit audit log limits.
    ///
    /// # Errors
    ///
    /// As [`Db::open`].
    pub fn open_with(config: &PgConfig, audit_limits: AuditLimits) -> Result<Self> {
        let schema = config
            .schema()
            .context("no database schema configured for the server")?
            .to_owned();
        let config = server_config(config);
        let conn = off_runtime(|| -> Result<Conn> {
            let conn = connect(&config, audit_limits)?;
            check_encoding(&conn)?;
            // Servers starting at once take turns for the migration.
            conn.set_lock_timeout(Some(wemailit_sql::DEFAULT_LOCK_TIMEOUT))?;
            migrate(&conn, &schema)?;
            conn.set_lock_timeout(Some(SERVER_LOCK_TIMEOUT))?;
            Ok(conn)
        })?;
        Ok(Self {
            inner: Arc::new(DbInner {
                conn: Mutex::new(Slot {
                    conn: Some(conn),
                    used: Some(Instant::now()),
                    retry_at: None,
                }),
                gate: Arc::new(tokio::sync::Semaphore::new(1)),
                config,
                audit_limits,
            }),
        })
    }

    /// Runs `f` with the connection on the blocking pool, after waiting (as a
    /// future, at most [`CALL_WAIT`]) for the calls before it.
    ///
    /// # Errors
    ///
    /// Whatever `f` returns, [`DatabaseUnavailable`], a lost connection that
    /// cannot be made again, or a failed task.
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Conn) -> Result<T> + Send + 'static,
    {
        let permit = tokio::time::timeout(CALL_WAIT, self.inner.gate.clone().acquire_owned())
            .await
            .map_err(|_| DatabaseUnavailable::Busy)?
            .map_err(|_| DatabaseUnavailable::Unreachable)?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            inner.run(f)
        })
        .await
        .context("database task failed")?
    }

    /// Runs `f` and waits for it (start-up, and callers that are not async). It
    /// runs on a plain thread of its own, so it may be called from anywhere,
    /// an async worker thread included, but never from inside another call (the
    /// connection's mutex is not reentrant).
    ///
    /// # Errors
    ///
    /// As [`Db::call`].
    pub fn call_sync<T: Send>(&self, f: impl FnOnce(&mut Conn) -> Result<T> + Send) -> Result<T> {
        off_runtime(|| self.inner.run(f))
    }

    /// Tests: replaces the connection at the next call, as after a failure.
    #[doc(hidden)]
    pub fn forget_connection(&self) {
        let mut slot = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.conn = None;
    }
}

impl DbInner {
    fn run<T>(&self, f: impl FnOnce(&mut Conn) -> Result<T>) -> Result<T> {
        let mut slot = match self.conn.lock() {
            Ok(slot) => slot,
            Err(poisoned) => {
                // A panic inside an earlier call: its transaction, cursor or
                // setting may still be on the connection. A new session
                // carries none of them.
                let mut slot = poisoned.into_inner();
                slot.conn = None;
                self.conn.clear_poison();
                slot
            }
        };
        let now = Instant::now();
        if slot.conn.as_ref().is_some_and(|c| {
            c.is_broken()
                || c.in_transaction()
                || (slot
                    .used
                    .is_some_and(|u| now.duration_since(u) >= IDLE_CHECK)
                    && c.execute("SELECT 1", []).is_err())
        }) {
            slot.conn = None;
        }
        if slot.conn.is_none() {
            if slot.retry_at.is_some_and(|at| now < at) {
                return Err(DatabaseUnavailable::Unreachable.into());
            }
            match self.reconnect() {
                Ok(conn) => {
                    slot.conn = Some(conn);
                    slot.retry_at = None;
                }
                Err(e) => {
                    slot.retry_at = Some(Instant::now() + CONNECT_BACKOFF);
                    return Err(e);
                }
            }
        }
        slot.used = Some(Instant::now());
        let Some(conn) = slot.conn.as_mut() else {
            anyhow::bail!("no database connection");
        };
        let result = f(conn);
        // A rollback that could not be confirmed, or a transaction left open
        // (a forgotten `Tx`): the next call starts on a new session.
        if conn.is_broken() || conn.in_transaction() {
            slot.conn = None;
        }
        result
    }

    /// A new connection, after checking that the schema is still at this
    /// server's version (a newer server may have migrated it meanwhile).
    fn reconnect(&self) -> Result<Conn> {
        let conn = connect(&self.config, self.audit_limits)?;
        let version = schema_version(&conn)?;
        let known = known_version()?;
        anyhow::ensure!(
            version == known,
            "the server database now has schema version {version}, but this server needs \
             {known}; another version of WeMailIt changed it. Restart this server (or upgrade)"
        );
        Ok(conn)
    }
}

/// Runs `f` on a plain scoped thread: the PostgreSQL client must not run on an
/// async runtime worker thread, and this is safe from any thread.
pub(crate) fn off_runtime<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| match s.spawn(f).join() {
        Ok(v) => v,
        Err(panic) => std::panic::resume_unwind(panic),
    })
}

/// Connects and stores the audit log limits as session settings, so [`audit`] can
/// apply them without every caller passing them along (`set_config` takes the
/// values as parameters).
fn connect(config: &PgConfig, audit_limits: AuditLimits) -> Result<Conn> {
    let conn = Conn::connect(config).context("cannot connect to the server database")?;
    let retention = if audit_limits.retention_days > 0 {
        (i64::from(audit_limits.retention_days) * 86_400).to_string()
    } else {
        String::new()
    };
    conn.execute(
        "SELECT set_config('wemailit.audit_max_rows', ?1, false),
                set_config('wemailit.audit_retention', ?2, false)",
        params![audit_limits.max_rows.max(2).to_string(), retention],
    )?;
    Ok(conn)
}

pub(crate) fn known_version() -> Result<i32> {
    Ok(i32::try_from(PG_MIGRATIONS.len())?)
}

/// Refuses a database whose encoding is not UTF-8: the server stores
/// names, addresses and settings in every language, and PostgreSQL would
/// refuse such text row by row with a conversion error.
///
/// # Errors
///
/// Another encoding (the message says what to do), or database errors.
pub(crate) fn check_encoding(conn: &Conn) -> Result<()> {
    let encoding: String = conn.query_row("SHOW server_encoding", [], |r| r.get(0))?;
    anyhow::ensure!(
        encoding.eq_ignore_ascii_case("UTF8"),
        "the PostgreSQL database uses the {encoding} encoding; WeMailIt needs UTF8. Create the \
         database with ENCODING 'UTF8' (see docs/install.md) and point WEMAILIT_DATABASE_URL at it"
    );
    Ok(())
}

/// The schema version (0 when the version table is empty).
pub(crate) fn schema_version(conn: &Conn) -> Result<i32> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?)
}

/// Checks the server's schema name: [`wemailit_sql::validate_schema_name`], and
/// not one of PostgreSQL's shared schemas (`public`, where every role may have
/// created objects, and `information_schema`; `pg_…` is refused by the former).
///
/// # Errors
///
/// When the name cannot be the server's schema.
pub fn check_schema_name(schema: &str) -> Result<()> {
    wemailit_sql::validate_schema_name(schema)?;
    anyhow::ensure!(
        !matches!(schema, "public" | "information_schema"),
        "the server's data cannot go into the shared schema \"{schema}\"; choose its own \
         schema (WEMAILIT_DATABASE_SCHEMA, default {DEFAULT_SCHEMA})"
    );
    Ok(())
}

/// Whether the schema exists and, if so, whether the connecting role owns it.
fn schema_owner_is_me(conn: &Conn, schema: &str) -> Result<Option<bool>> {
    Ok(conn
        .query_row(
            "SELECT nspowner = (SELECT oid FROM pg_roles WHERE rolname = current_user)
               FROM pg_namespace WHERE nspname::text = ?1",
            params![schema],
            |r| r.get(0),
        )
        .optional()?)
}

/// How many tables, sequences, views or functions in the schema the connecting
/// role does not own.
fn objects_owned_by_others(conn: &Conn, schema: &str) -> Result<i64> {
    Ok(conn.query_row(
        "WITH me AS (SELECT oid FROM pg_roles WHERE rolname = current_user),
              ns AS (SELECT oid FROM pg_namespace WHERE nspname::text = ?1)
         SELECT (SELECT count(*) FROM pg_class c
                  WHERE c.relnamespace = (SELECT oid FROM ns)
                    AND c.relowner <> (SELECT oid FROM me))
              + (SELECT count(*) FROM pg_proc p
                  WHERE p.pronamespace = (SELECT oid FROM ns)
                    AND p.proowner <> (SELECT oid FROM me))",
        params![schema],
        |r| r.get(0),
    )?)
}

/// Whether the schema holds a table (or partitioned table) named `table`.
fn holds_table(conn: &Conn, schema: &str, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname::text = ?1 AND c.relname::text = ?2 AND c.relkind IN ('r', 'p'))",
        params![schema, table],
        |r| r.get(0),
    )?)
}

/// Refuses a schema that holds the engine's mail store, or a version table
/// that is not the server's (security review A-L1): both stores keep a
/// `schema_version`, and one schema for both would make each read the other's
/// version. `server_settings` and `message_search` are each store's own
/// tables.
fn check_schema_is_the_servers(conn: &Conn, schema: &str, version: i32) -> Result<()> {
    anyhow::ensure!(
        !holds_table(conn, schema, "message_search")?,
        "the database schema \"{schema}\" holds the mail store's data; the server's own \
         data needs a schema of its own (default {DEFAULT_SCHEMA})"
    );
    anyhow::ensure!(
        version == 0 || holds_table(conn, schema, "server_settings")?,
        "the database schema \"{schema}\" has a schema_version table but not the server's \
         tables; the server's own data needs a schema of its own (default {DEFAULT_SCHEMA})"
    );
    Ok(())
}

/// The advisory key the migrations of `schema` (and the import of an old
/// `server.db` into it, [`crate::import`]) run under, after checking the name.
pub(crate) fn migrate_lock_key(schema: &str) -> Result<i64> {
    check_schema_name(schema)?;
    Ok(wemailit_sql::lock_key(&format!(
        "wemailit.server.migrate/{schema}"
    )))
}

/// Inside a transaction holding [`migrate_lock_key`]: creates the schema when
/// it does not exist, refuses one that another role owns (or that holds
/// objects another role owns), and creates the version table if needed. See
/// [`migrate`].
pub(crate) fn prepare_schema(tx: &Conn, schema: &str) -> Result<()> {
    check_schema_name(schema)?;
    match schema_owner_is_me(tx, schema)? {
        None => tx.batch(&format!("CREATE SCHEMA \"{schema}\""))?,
        Some(true) => {}
        Some(false) => anyhow::bail!(
            "the database schema \"{schema}\" belongs to another role; the server only \
             uses a schema its own database user owns. Let that user own it (ALTER SCHEMA \
             \"{schema}\" OWNER TO ...), or choose another WEMAILIT_DATABASE_SCHEMA"
        ),
    }
    let others = objects_owned_by_others(tx, schema)?;
    anyhow::ensure!(
        others == 0,
        "the database schema \"{schema}\" holds {others} tables or functions that belong \
         to another role; the server only uses a schema whose contents its own database \
         user owns"
    );
    tx.batch(&format!(
        "CREATE TABLE IF NOT EXISTS \"{schema}\".schema_version (
             version INT PRIMARY KEY,
             applied_at BIGINT NOT NULL
         );"
    ))?;
    Ok(())
}

/// Creates the schema (only when it does not exist: `CREATE SCHEMA` needs the
/// database's `CREATE` privilege even with `IF NOT EXISTS`, which a role given
/// a schema of its own need not have) and its version table if needed, then
/// applies the missing migrations, each in one transaction under an advisory
/// lock for this schema (two servers starting at once take turns; the second
/// finds the work done). An existing schema is used only when the connecting
/// role owns it and everything in it: in a shared database another role could
/// otherwise create `server` first, or tables that look like the server's, and
/// read or drop what the server stores there. The schema name is checked
/// before it is put into the SQL.
///
/// A schema not in use yet is set up only while holding the import lock
/// ([`wait_for_import_lock`]): a server importing an old `server.db` into it
/// holds that lock until its import is done, so this server waits and then
/// finds the imported data, instead of making an empty schema next to an old
/// file being imported (and offering First Time Setup).
fn migrate(conn: &Conn, schema: &str) -> Result<()> {
    let fresh = !(has_version_table(conn, schema)? && schema_version(conn)? > 0);
    if !fresh {
        return migrate_locked(conn, schema);
    }
    wait_for_import_lock(conn, schema, IMPORT_WAIT_LOG)?;
    migrate_locked(conn, schema)?;
    release_import_lock(conn, schema)
}

/// How often a server waiting for another's import says so in the log.
pub(crate) const IMPORT_WAIT_LOG: Duration = Duration::from_secs(30);

/// The session advisory key of the import of an old `server.db` into
/// `schema` ([`crate::import::server`]), after checking the name.
pub(crate) fn import_lock_key(schema: &str) -> Result<i64> {
    check_schema_name(schema)?;
    Ok(wemailit_sql::lock_key(&format!(
        "wemailit.server.import/{schema}"
    )))
}

/// Takes the import lock of `schema` for this session (released by
/// [`release_import_lock`] or when the connection closes, also on a crash),
/// waiting as long as another server holds it: an import of a large old file
/// can take minutes, and giving up would leave this server unable to start.
/// While waiting, an info line every `log_every` says why.
///
/// # Errors
///
/// Database errors.
pub(crate) fn wait_for_import_lock(conn: &Conn, schema: &str, log_every: Duration) -> Result<()> {
    let key = import_lock_key(schema)?;
    let mut logged: Option<Instant> = None;
    loop {
        let got: bool = conn
            .query_row("SELECT pg_try_advisory_lock(?1)", params![key], |r| {
                r.get(0)
            })
            .context("cannot take the import lock of the server database")?;
        if got {
            return Ok(());
        }
        if logged.is_none_or(|at| at.elapsed() >= log_every) {
            tracing::info!(
                schema,
                "another WeMailIt server is importing an old server database into this \
                 database schema; waiting for it to finish"
            );
            logged = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Releases what [`wait_for_import_lock`] took.
///
/// # Errors
///
/// Database errors.
pub(crate) fn release_import_lock(conn: &Conn, schema: &str) -> Result<()> {
    let key = import_lock_key(schema)?;
    conn.query_row("SELECT pg_advisory_unlock(?1)", params![key], |r| {
        r.get::<bool>(0)
    })?;
    Ok(())
}

fn migrate_locked(conn: &Conn, schema: &str) -> Result<()> {
    let lock = migrate_lock_key(schema)?;
    let known = known_version()?;
    loop {
        let tx = conn.write_immediate(lock)?;
        prepare_schema(&tx, schema)?;
        let version = schema_version(&tx)?;
        check_schema_is_the_servers(&tx, schema, version)?;
        anyhow::ensure!(
            version <= known,
            "the server database has schema version {version}, newer than this server ({known}); upgrade WeMailIt"
        );
        if version == known {
            tx.commit()?;
            return Ok(());
        }
        let next = version + 1;
        let parts = PG_MIGRATIONS[usize::try_from(version)?];
        // The same step as the import of an old server.db runs
        // (`wemailit_sql::apply_after_baseline`).
        wemailit_sql::apply_migration(
            &tx,
            parts,
            i64::from(next),
            crate::clock::Clock::system().now(),
        )
        .with_context(|| format!("server database migration {next} failed"))?;
        tx.commit()?;
    }
}

/// Starts a write transaction and takes this schema's write lock (a transaction
/// advisory lock, released at commit or rollback). The server's own calls are
/// already one at a time (see [`Db`]); the lock makes other processes on the same
/// schema wait, as SQLite's `BEGIN IMMEDIATE` did. The key comes from the
/// schema's name inside PostgreSQL, so servers in other schemas (tests) never
/// wait for each other.
///
/// The transaction is READ COMMITTED whatever the role's or database's
/// `default_transaction_isolation` says: under REPEATABLE READ the snapshot
/// would be taken by the lock statement itself, before it waits, and a writer
/// that waited would then decide on what was there before the other one
/// committed (a count-then-insert cap would be stale). And the lock must
/// really be taken: `pg_advisory_xact_lock(NULL)` takes none and raises no
/// error, which is what a `search_path` naming no existing schema would give,
/// so that fails here instead.
///
/// The advisory key is visible to every role that can connect to the same
/// database: one that holds it makes this server's writes wait (up to
/// [`SERVER_LOCK_TIMEOUT`] each). Give the server a database of its own (see
/// `docs/install.md`).
///
/// # Errors
///
/// Database errors, the lock timeout passing, or no current schema.
pub fn write_tx(conn: &Conn) -> Result<Tx<'_>> {
    let tx = conn.write()?;
    tx.execute("SET TRANSACTION ISOLATION LEVEL READ COMMITTED", [])?;
    let locked: bool = tx.query_row(
        "SELECT current_schema() IS NOT NULL
                AND pg_advisory_xact_lock(
                        hashtextextended('wemailit.server.write/' || current_schema(), 0)
                    ) IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        locked,
        "the server database's schema does not exist on this connection, so its write lock \
         cannot be taken; check WEMAILIT_DATABASE_SCHEMA"
    );
    Ok(tx)
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

/// Whether first-time setup has completed.
///
/// # Errors
///
/// Database errors.
pub fn setup_completed(conn: &Conn) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT completed_at IS NOT NULL FROM setup_state WHERE id = 1",
        [],
        |r| r.get(0),
    )?)
}

/// The stored setup code hash and wrong attempts, if setup is not complete.
///
/// # Errors
///
/// Database errors.
pub fn setup_code(conn: &Conn) -> Result<Option<(Vec<u8>, u32)>> {
    Ok(conn
        .query_row(
            "SELECT code_hash, code_failures FROM setup_state
             WHERE id = 1 AND completed_at IS NULL AND code_hash IS NOT NULL",
            [],
            |r| Ok((r.get::<Vec<u8>>(0)?, r.get::<u32>(1)?)),
        )
        .optional()?)
}

/// Replaces the setup code hash, resets the wrong-attempt counter and ends every
/// setup session: a setup session never outlives the code it was opened with.
///
/// # Errors
///
/// Database errors.
pub fn set_setup_code(conn: &Conn, hash: &[u8], now: i64) -> Result<()> {
    conn.execute(
        "UPDATE setup_state SET code_hash = ?1, code_failures = 0, code_created_at = ?2
         WHERE id = 1 AND completed_at IS NULL",
        params![hash, now],
    )?;
    conn.execute("DELETE FROM setup_sessions", [])?;
    Ok(())
}

/// Sets the wrong-attempt counter.
///
/// # Errors
///
/// Database errors.
pub fn set_setup_failures(conn: &Conn, failures: u32) -> Result<()> {
    conn.execute(
        "UPDATE setup_state SET code_failures = ?1 WHERE id = 1",
        params![failures],
    )?;
    Ok(())
}

/// Marks setup complete and destroys the setup code. Returns `false` if setup was
/// already complete, which makes completion race-safe: only one transaction can flip
/// `completed_at` from `NULL`.
///
/// # Errors
///
/// Database errors.
pub fn mark_setup_completed(conn: &Conn, now: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE setup_state SET completed_at = ?1, code_hash = NULL, code_failures = 0
         WHERE id = 1 AND completed_at IS NULL",
        params![now],
    )?;
    conn.execute("DELETE FROM setup_sessions", [])?;
    Ok(n == 1)
}

/// Stores a setup session.
///
/// # Errors
///
/// Database errors.
pub fn insert_setup_session(conn: &Conn, hash: &[u8], now: i64, expires_at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO setup_sessions (token_hash, created_at, expires_at) VALUES (?1, ?2, ?3)",
        params![hash, now, expires_at],
    )?;
    Ok(())
}

/// The expiry of a live setup session.
///
/// # Errors
///
/// Database errors.
pub fn setup_session_expiry(conn: &Conn, hash: &[u8], now: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT expires_at FROM setup_sessions WHERE token_hash = ?1 AND expires_at > ?2",
            params![hash, now],
            |r| r.get(0),
        )
        .optional()?)
}

/// Deletes expired sessions and setup sessions.
///
/// # Errors
///
/// Database errors.
pub fn purge_expired(conn: &Conn, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM setup_sessions WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM sessions WHERE expires_at <= ?1 OR last_seen_at + idle_timeout <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM two_step_pending_secrets WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM trusted_browsers WHERE expires_at <= ?1",
        params![now],
    )?;
    delete_expired_relink_allowances(conn, now)?;
    people::delete_expired_link_requests(conn, now)?;
    // After the pending sign-ins: a provisional person whose sign-in is gone goes
    // too, which releases their claim; then expired, unclaimed invitations.
    delete_orphan_provisional_people(conn, now)?;
    delete_expired_sso_invitations(conn, now)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Users and sessions
// ---------------------------------------------------------------------------

/// A role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Manages the server.
    Administrator,
    /// Uses mail.
    User,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Administrator => "administrator",
            Self::User => "user",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "administrator" => Ok(Self::Administrator),
            "user" => Ok(Self::User),
            other => Err(anyhow!("unknown role {other:?} in database")),
        }
    }
}

/// A user row.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the row's columns, independent facts
pub struct User {
    /// Internal id.
    pub id: i64,
    /// Id shown in the API.
    pub public_id: String,
    /// Normalised email address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Role.
    pub role: Role,
    /// Disabled accounts cannot sign in.
    pub disabled: bool,
    /// Two-step verification must be set up at next sign-in (the first
    /// administrator's choice in setup), whatever the policy says.
    pub two_step_setup_required: bool,
    /// Two-step verification is on: the stored fact `users.two_step_on`, set
    /// when the first authenticator app or key is confirmed and cleared only by
    /// Turn Off or a Reset (design/mockups/passkeys.html, D9). An app alone
    /// also counts, whatever the fact says.
    pub two_step_enabled: bool,
    /// An added person whose first single sign-on still waits for its second
    /// step: they can only finish that sign-in (see [`finish_provisional`]).
    pub provisional: bool,
    /// The provider (public id) whose administrators group made this person an
    /// administrator; `None` for every other administrator and for people.
    pub sso_admin_provider: Option<String>,
}

const USER_COLS: &str = "u.id, u.public_id, u.email, u.name, u.role, u.disabled, \
     u.two_step_setup_required, \
     (u.two_step_on OR EXISTS (SELECT 1 FROM two_step_credentials t WHERE t.user_id = u.id)), \
     u.provisional, u.sso_admin_provider";

/// Number of columns in [`USER_COLS`]; further columns of a query start here.
const USER_COL_COUNT: usize = 10;

type UserRow = (
    i64,
    String,
    String,
    String,
    String,
    bool,
    bool,
    bool,
    bool,
    Option<String>,
);

fn user_from_row(r: &Row<'_>) -> wemailit_sql::Result<UserRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
    ))
}

fn build_user(t: UserRow) -> Result<User> {
    Ok(User {
        id: t.0,
        public_id: t.1,
        email: t.2,
        name: t.3,
        role: Role::parse(&t.4)?,
        disabled: t.5,
        two_step_setup_required: t.6,
        two_step_enabled: t.7,
        provisional: t.8,
        sso_admin_provider: t.9,
    })
}

/// A new user.
#[derive(Debug)]
pub struct NewUser<'a> {
    /// Public id.
    pub public_id: &'a str,
    /// Normalised email.
    pub email: &'a str,
    /// Name.
    pub name: &'a str,
    /// Role.
    pub role: Role,
    /// Pending two-step set-up.
    pub two_step_setup_required: bool,
}

/// Inserts a user and returns its internal id.
///
/// # Errors
///
/// Database errors, including a duplicate email address.
pub fn insert_user(conn: &Conn, u: &NewUser<'_>, now: i64) -> Result<i64> {
    Ok(conn.query_row(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) RETURNING id",
        params![u.public_id, u.email, u.name, u.role.as_str(), u.two_step_setup_required, now],
        |r| r.get(0),
    )?)
}

/// `users.origin` of people created by Mailbox Login.
pub const ORIGIN_MAILBOX_LOGIN: &str = "mailbox_login";

/// The user with this normalised email, created (role `user`, no WeMailIt
/// password, origin [`ORIGIN_MAILBOX_LOGIN`]) if there is none and fewer than
/// `max_created` people were created that way. Returns the user and whether it
/// was created, or `None` when there is no such user and the cap is reached.
///
/// Runs in a [`write_tx`] of its own (call it outside a transaction): the cap
/// is counted and the person inserted as one step, also against another server
/// on the same schema (under PostgreSQL's READ COMMITTED two inserts outside
/// the lock could both count below the cap).
///
/// # Errors
///
/// Database errors, or a transaction already open on `conn`.
pub fn find_or_create_mailbox_user(
    conn: &Conn,
    email: &str,
    new_public_id: &str,
    name: &str,
    max_created: u32,
    now: i64,
) -> Result<Option<(User, bool)>> {
    let tx = write_tx(conn)?;
    let created = tx.execute(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at, updated_at, origin)
         SELECT ?1::text, ?2::text, ?3::text, 'user', FALSE, ?4::bigint, ?4::bigint, ?6::text
          WHERE (SELECT COUNT(*) FROM users WHERE origin = ?6) < ?5
         ON CONFLICT (email) DO NOTHING",
        params![new_public_id, email, name, now, max_created, ORIGIN_MAILBOX_LOGIN],
    )? == 1;
    let found = user_with_password(&tx, email)?.map(|(user, _)| (user, created));
    tx.commit()?;
    Ok(found)
}

/// Stores or replaces a user's password hash. A password an administrator
/// stopped with a password link ([`password_links::stop_password`]) works again
/// only through a new one: this clears the stop.
///
/// # Errors
///
/// Database errors.
pub fn set_password(conn: &Conn, user_id: i64, phc: &str, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO password_credentials (user_id, phc, changed_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET phc = excluded.phc, changed_at = excluded.changed_at,
             stopped_at = NULL, stopped_by = NULL",
        params![user_id, phc, now],
    )?;
    Ok(())
}

/// Replaces a password hash with a stronger hash of the same password (an
/// upgrade at sign-in). `changed_at` stays: the password did not change.
///
/// # Errors
///
/// Database errors.
pub fn rehash_password(conn: &Conn, user_id: i64, phc: &str) -> Result<()> {
    conn.execute(
        "UPDATE password_credentials SET phc = ?2 WHERE user_id = ?1",
        params![user_id, phc],
    )?;
    Ok(())
}

/// A user and their password hash, by normalised email. A password stopped
/// by a password link reads as none (sign-in fails like a wrong password).
///
/// # Errors
///
/// Database errors.
pub fn user_with_password(conn: &Conn, email: &str) -> Result<Option<(User, Option<String>)>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, CASE WHEN p.stopped_at IS NULL THEN p.phc END FROM users u
                 LEFT JOIN password_credentials p ON p.user_id = u.id WHERE u.email = ?1"
            ),
            params![email],
            |r| Ok((user_from_row(r)?, r.get::<Option<String>>(USER_COL_COUNT)?)),
        )
        .optional()?;
    row.map(|(u, p)| Ok((build_user(u)?, p))).transpose()
}

/// A user's password hash by internal id (none while a password link stopped
/// it).
///
/// # Errors
///
/// Database errors.
pub fn password_of(conn: &Conn, user_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT phc FROM password_credentials WHERE user_id = ?1 AND stopped_at IS NULL",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Session kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// A normal sign-in.
    Standard,
    /// The administrator recovery sign-in (shorter lifetime).
    Recovery,
}

impl SessionKind {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Recovery => "recovery",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "standard" => Ok(Self::Standard),
            "recovery" => Ok(Self::Recovery),
            other => Err(anyhow!("unknown session kind {other:?} in database")),
        }
    }
}

/// What the second step of a sign-in was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SecondStep {
    /// None was asked (two-step verification off, or not asked after this
    /// sign-in method).
    None,
    /// A code from the authenticator app.
    Code,
    /// A recovery code.
    RecoveryCode,
    /// The code was skipped because this browser is trusted.
    TrustedBrowser,
    /// A passkey sign-in: the verified passkey is both steps (D7).
    Passkey,
    /// A security key (or passkey) after the first step (D8).
    SecurityKey,
}

impl SecondStep {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Code => "code",
            Self::RecoveryCode => "recovery_code",
            Self::TrustedBrowser => "trusted_browser",
            Self::Passkey => "passkey",
            Self::SecurityKey => "security_key",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "none" => Ok(Self::None),
            "code" => Ok(Self::Code),
            "recovery_code" => Ok(Self::RecoveryCode),
            "trusted_browser" => Ok(Self::TrustedBrowser),
            "passkey" => Ok(Self::Passkey),
            "security_key" => Ok(Self::SecurityKey),
            other => Err(anyhow!("unknown second step {other:?} in database")),
        }
    }
}

/// A live session and its user.
#[derive(Debug, Clone)]
pub struct Session {
    /// The user.
    pub user: User,
    /// Kind.
    pub kind: SessionKind,
    /// Last activity.
    pub last_seen_at: i64,
    /// Idle timeout in seconds.
    pub idle_timeout: i64,
    /// Absolute expiry.
    pub expires_at: i64,
    /// The sign-in method (see [`SESSION_METHOD_LOCAL`]).
    pub method: String,
    /// The second step of the sign-in.
    pub second_step: SecondStep,
    /// Opaque id in the person's own session list.
    pub public_id: String,
    /// Until when this session's "Confirm It Is You" proof holds (0: none).
    pub confirmed_until: i64,
    /// Until when a code (or recovery code) typed into Confirm It Is You holds
    /// for the person's own authenticator app and recovery codes (0: none).
    pub code_confirmed_until: i64,
    /// The first step (see [`passkeys::first_step`]); `passkey` for a passkey
    /// sign-in, whose method stays `local_accounts` (D7).
    pub first_step: String,
    /// The key that was the first or the second step, if any.
    pub passkey_id: Option<i64>,
}

impl Session {
    /// When the session expires if idle from now on.
    pub fn idle_expires_at(&self) -> i64 {
        (self.last_seen_at + self.idle_timeout).min(self.expires_at)
    }
}

/// A new session row.
#[derive(Debug)]
pub struct NewSession<'a> {
    /// Token hash.
    pub token_hash: &'a [u8],
    /// Opaque id in the person's session list.
    pub public_id: &'a str,
    /// User.
    pub user_id: i64,
    /// Kind.
    pub kind: SessionKind,
    /// Idle timeout.
    pub idle_timeout: i64,
    /// Absolute expiry.
    pub expires_at: i64,
    /// Client address.
    pub client_ip: Option<String>,
    /// The sign-in method the session came from (see [`SESSION_METHOD_LOCAL`]).
    pub method: &'a str,
    /// The second step of the sign-in.
    pub second_step: SecondStep,
    /// Short browser description ("Firefox On Linux").
    pub label: &'a str,
    /// Until when the sign-in itself counts as "Confirm It Is You" (0: not at all).
    pub confirmed_until: i64,
    /// For Mailbox Login: the IMAP server that checked the password.
    pub verified_endpoint: Option<&'a str>,
    /// The first step (see [`passkeys::first_step`]).
    pub first_step: &'a str,
    /// The key that was the first or the second step.
    pub passkey_id: Option<i64>,
}

/// Session method of a password sign-in with Local Accounts (and of the session
/// started by setup).
pub const SESSION_METHOD_LOCAL: &str = "local_accounts";
/// Session method of the administrator recovery sign-in.
pub const SESSION_METHOD_RECOVERY: &str = "recovery";
/// Session method of Mailbox Login.
pub const SESSION_METHOD_MAILBOX: &str = "mailbox_login";

/// Session method of a Single Sign-On sign-in through one provider.
pub fn session_method_sso(provider_public_id: &str) -> String {
    format!("sso:{provider_public_id}")
}

/// Maximum sessions per user; the oldest are removed beyond this.
pub const MAX_SESSIONS_PER_USER: i64 = 20;

/// Stores a session and trims the user's oldest sessions beyond
/// [`MAX_SESSIONS_PER_USER`].
///
/// # Errors
///
/// Database errors.
pub fn insert_session(conn: &Conn, s: &NewSession<'_>, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at, idle_timeout,
                               expires_at, client_ip, method, second_step, public_id, label,
                               verified_endpoint, first_step, passkey_id, confirmed_until)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            s.token_hash,
            s.user_id,
            s.kind.as_str(),
            now,
            s.idle_timeout,
            s.expires_at,
            s.client_ip,
            s.method,
            s.second_step.as_str(),
            s.public_id,
            s.label,
            s.verified_endpoint,
            s.first_step,
            s.passkey_id,
            s.confirmed_until
        ],
    )?;
    conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND token_hash NOT IN (
             SELECT token_hash FROM sessions WHERE user_id = ?1
             ORDER BY created_at DESC, seq DESC LIMIT ?2)",
        params![s.user_id, MAX_SESSIONS_PER_USER],
    )?;
    people::touch_last_active(conn, s.user_id, now)?;
    Ok(())
}

/// A session by token hash if it has not expired (idle or absolute) and its user is
/// not disabled. Refreshes `last_seen_at` when it is more than a minute old.
///
/// # Errors
///
/// Database errors.
pub fn live_session(conn: &Conn, hash: &[u8], now: i64) -> Result<Option<Session>> {
    session_if_live(conn, hash, now, true)
}

/// [`live_session`] for a passive request (the mail window's status poll, or a
/// read it makes by itself and marks with `X-Passive-Request`). It checks
/// exactly what [`live_session`] checks, but never refreshes
/// `last_seen_at`, so the request neither extends the
/// session's idle time nor counts as activity for background sync.
///
/// # Errors
///
/// Database errors.
pub fn live_session_passive(conn: &Conn, hash: &[u8], now: i64) -> Result<Option<Session>> {
    session_if_live(conn, hash, now, false)
}

fn session_if_live(conn: &Conn, hash: &[u8], now: i64, touch: bool) -> Result<Option<Session>> {
    let n = USER_COL_COUNT;
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, s.kind, s.last_seen_at, s.idle_timeout, s.expires_at,
                        s.method, s.second_step, s.public_id, s.confirmed_until,
                        s.first_step, s.passkey_id, s.code_confirmed_until
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2
                   AND s.last_seen_at + s.idle_timeout > ?2 AND NOT u.disabled"
            ),
            params![hash, now],
            |r| {
                Ok((
                    user_from_row(r)?,
                    r.get::<String>(n)?,
                    (
                        r.get::<i64>(n + 1)?,
                        r.get::<i64>(n + 2)?,
                        r.get::<i64>(n + 3)?,
                    ),
                    r.get::<String>(n + 4)?,
                    r.get::<String>(n + 5)?,
                    r.get::<Option<String>>(n + 6)?,
                    (r.get::<i64>(n + 7)?, r.get::<i64>(n + 10)?),
                    (r.get::<String>(n + 8)?, r.get::<Option<i64>>(n + 9)?),
                ))
            },
        )
        .optional()?;
    let Some((
        u,
        kind,
        (last_seen_at, idle_timeout, expires_at),
        method,
        second,
        public_id,
        (confirmed_until, code_confirmed_until),
        (first_step, passkey_id),
    )) = row
    else {
        return Ok(None);
    };
    let kind = SessionKind::parse(&kind)?;
    let mut last_seen_at = last_seen_at;
    if touch && now - last_seen_at >= 60 {
        conn.execute(
            "UPDATE sessions SET last_seen_at = ?2 WHERE token_hash = ?1",
            params![hash, now],
        )?;
        people::touch_last_active(conn, u.0, now)?;
        last_seen_at = now;
    }
    Ok(Some(Session {
        user: build_user(u)?,
        kind,
        last_seen_at,
        idle_timeout,
        expires_at,
        method,
        second_step: SecondStep::parse(&second)?,
        public_id: public_id.unwrap_or_default(),
        confirmed_until,
        code_confirmed_until,
        first_step,
        passkey_id,
    }))
}

/// Records a "Confirm It Is You" proof in the session `hash`, valid until `until`.
///
/// # Errors
///
/// Database errors.
pub fn set_session_confirmed_until(conn: &Conn, hash: &[u8], until: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET confirmed_until = ?2 WHERE token_hash = ?1",
        params![hash, until],
    )?;
    Ok(())
}

/// Records that a code or recovery code was typed into "Confirm It Is You" in
/// the session `hash`, valid until `until` for the changes of the person's own
/// authenticator app and recovery codes.
///
/// # Errors
///
/// Database errors.
pub fn set_session_code_confirmed_until(conn: &Conn, hash: &[u8], until: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET code_confirmed_until = ?2 WHERE token_hash = ?1",
        params![hash, until],
    )?;
    Ok(())
}

/// One entry of a person's own session list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListEntry {
    /// Opaque id.
    pub public_id: String,
    /// Token hash (never leaves the server; used to mark the current one).
    pub token_hash: Vec<u8>,
    /// Kind.
    pub kind: SessionKind,
    /// Sign-in method.
    pub method: String,
    /// Second step.
    pub second_step: SecondStep,
    /// Browser label.
    pub label: String,
    /// Client address at sign-in.
    pub client_ip: Option<String>,
    /// Sign-in time.
    pub created_at: i64,
    /// Last activity.
    pub last_seen_at: i64,
    /// The first step (see [`passkeys::first_step`]).
    pub first_step: String,
}

/// The live sessions of a user, newest first.
///
/// # Errors
///
/// Database errors.
pub fn user_sessions(conn: &Conn, user_id: i64, now: i64) -> Result<Vec<SessionListEntry>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, token_hash, kind, method, second_step, label, client_ip, created_at,
                last_seen_at, first_step
           FROM sessions
          WHERE user_id = ?1 AND expires_at > ?2 AND last_seen_at + idle_timeout > ?2
          ORDER BY created_at DESC, seq DESC",
    )?;
    let rows = stmt
        .query_map(params![user_id, now], |r| {
            Ok((
                r.get::<Option<String>>(0)?,
                r.get::<Vec<u8>>(1)?,
                r.get::<String>(2)?,
                r.get::<String>(3)?,
                r.get::<String>(4)?,
                r.get::<String>(5)?,
                r.get::<Option<String>>(6)?,
                r.get::<i64>(7)?,
                r.get::<i64>(8)?,
                r.get::<String>(9)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|t| {
            Ok(SessionListEntry {
                first_step: t.9,
                public_id: t.0.unwrap_or_default(),
                token_hash: t.1,
                kind: SessionKind::parse(&t.2)?,
                method: t.3,
                second_step: SecondStep::parse(&t.4)?,
                label: t.5,
                client_ip: t.6,
                created_at: t.7,
                last_seen_at: t.8,
            })
        })
        .collect()
}

/// Deletes the session of `user_id` with this public id, unless it is `keep`.
/// Returns `None` when the person has no such session, `Some(false)` when it is
/// `keep`, `Some(true)` when it was deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_session_by_id(
    conn: &Conn,
    user_id: i64,
    public_id: &str,
    keep: &[u8],
) -> Result<Option<bool>> {
    let hash: Option<Vec<u8>> = conn
        .query_row(
            "SELECT token_hash FROM sessions WHERE user_id = ?1 AND public_id = ?2",
            params![user_id, public_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(hash) = hash else {
        return Ok(None);
    };
    if hash == keep {
        return Ok(Some(false));
    }
    conn.execute("DELETE FROM sessions WHERE token_hash = ?1", params![hash])?;
    Ok(Some(true))
}

/// Deletes every session of `user_id` except `keep`, and every pending sign-in of
/// the person. Returns how many sessions were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_other_user_sessions(conn: &Conn, user_id: i64, keep: &[u8]) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND token_hash != ?2",
        params![user_id, keep],
    )?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(n)
}

/// Deletes every session of a person and every pending sign-in of theirs except
/// `keep_pending` (the one turning two-step verification on). Returns how many
/// sessions were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_sessions_except_pending(
    conn: &Conn,
    user_id: i64,
    keep_pending: &[u8],
) -> Result<usize> {
    let n = conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1 AND token_hash != ?2",
        params![user_id, keep_pending],
    )?;
    Ok(n)
}

/// Token hashes of the pending sign-ins among `hashes` that still exist and
/// have not expired (the in-memory state kept for them can be dropped otherwise).
///
/// # Errors
///
/// Database errors.
pub fn live_pending_hashes(
    conn: &Conn,
    hashes: &[[u8; 32]],
    now: i64,
) -> Result<std::collections::HashSet<[u8; 32]>> {
    let mut stmt = conn.prepare_cached(
        "SELECT 1 FROM pending_sign_ins WHERE token_hash = ?1 AND expires_at > ?2",
    )?;
    let mut live = std::collections::HashSet::new();
    for h in hashes {
        if stmt
            .query_opt(params![h.as_slice(), now], |_| Ok(()))?
            .is_some()
        {
            live.insert(*h);
        }
    }
    Ok(live)
}

/// Deletes one session.
///
/// # Errors
///
/// Database errors.
pub fn delete_session(conn: &Conn, hash: &[u8]) -> Result<()> {
    conn.execute("DELETE FROM sessions WHERE token_hash = ?1", params![hash])?;
    Ok(())
}
/// Deletes all sessions and pending sign-ins of a user.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_sessions(conn: &Conn, user_id: i64) -> Result<()> {
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(())
}

/// Deletes the sessions (and pending sign-ins) of one user that were signed in
/// with `method`. Returns how many sessions were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_method_sessions(conn: &Conn, user_id: i64, method: &str) -> Result<usize> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1 AND method = ?2",
        params![user_id, method],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND method = ?2",
        params![user_id, method],
    )?)
}

/// A user by internal id.
///
/// # Errors
///
/// Database errors.
pub fn user_by_id(conn: &Conn, user_id: i64) -> Result<Option<User>> {
    let row = conn
        .query_row(
            &format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?1"),
            params![user_id],
            user_from_row,
        )
        .optional()?;
    row.map(build_user).transpose()
}

/// Marks the session a password change just opened: until `until` it may
/// review the person's keys once (D28). Set only by Change Password.
///
/// # Errors
///
/// Database errors.
pub fn set_password_review(conn: &Conn, hash: &[u8], until: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET password_review_until = ?2 WHERE token_hash = ?1",
        params![hash, until],
    )?;
    Ok(())
}

/// Uses up the password-change review marker of a session: `true` when the
/// session carried one that had not yet passed `now` (it is cleared either
/// way, so the review runs at most once).
///
/// # Errors
///
/// Database errors.
pub fn take_password_review(conn: &Conn, hash: &[u8], now: i64) -> Result<bool> {
    let live = conn.execute(
        "UPDATE sessions SET password_review_until = NULL
          WHERE token_hash = ?1 AND password_review_until IS NOT NULL
            AND password_review_until >= ?2",
        params![hash, now],
    )? == 1;
    if !live {
        conn.execute(
            "UPDATE sessions SET password_review_until = NULL WHERE token_hash = ?1",
            params![hash],
        )?;
    }
    Ok(live)
}

/// The sign-in method of a session.
///
/// # Errors
///
/// Database errors.
pub fn session_method(conn: &Conn, hash: &[u8]) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT method FROM sessions WHERE token_hash = ?1",
            params![hash],
            |r| r.get(0),
        )
        .optional()?)
}

/// How a session was signed in: its method and, for Mailbox Login, the IMAP
/// server that checked the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOrigin {
    /// The sign-in method (see [`SESSION_METHOD_LOCAL`]).
    pub method: String,
    /// The `ServerEndpoint::fingerprint` of the IMAP server that checked a
    /// Mailbox Login password.
    pub verified_endpoint: Option<String>,
}

/// The [`SessionOrigin`] of a session.
///
/// # Errors
///
/// Database errors.
pub fn session_origin(conn: &Conn, hash: &[u8]) -> Result<Option<SessionOrigin>> {
    Ok(conn
        .query_row(
            "SELECT method, verified_endpoint FROM sessions WHERE token_hash = ?1",
            params![hash],
            |r| {
                Ok(SessionOrigin {
                    method: r.get(0)?,
                    verified_endpoint: r.get(1)?,
                })
            },
        )
        .optional()?)
}

/// Whether the session `hash` still opens mail as it did: live (not expired,
/// idle or absolute), standard, its user enabled, and a WeMailIt password
/// session (`checked_by` `None`) or a Mailbox Login session checked by the IMAP
/// server `checked_by`. Does not refresh `last_seen_at`.
///
/// # Errors
///
/// Database errors.
pub fn session_opens_mail(
    conn: &Conn,
    hash: &[u8],
    checked_by: Option<&str>,
    now: i64,
) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
              WHERE s.token_hash = ?1 AND s.kind = 'standard' AND s.expires_at > ?2
                AND s.last_seen_at + s.idle_timeout > ?2 AND NOT u.disabled
                AND ((?3::text IS NULL AND s.method = ?4)
                     OR (s.method = ?5 AND s.verified_endpoint = ?3))",
            params![
                hash,
                now,
                checked_by,
                SESSION_METHOD_LOCAL,
                SESSION_METHOD_MAILBOX
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Whether the single sign-on session `hash` still opens mail
/// (people-and-devices.html decision 22): live (not expired, idle or
/// absolute), standard, its person enabled, and its identity link to the
/// session's provider still there. Which accounts it opens (the linked
/// mailboxes at the Mail Server) is the caller's scope. Does not refresh
/// `last_seen_at`.
///
/// # Errors
///
/// Database errors.
pub fn sso_session_opens_mail(conn: &Conn, hash: &[u8], now: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
              WHERE s.token_hash = ?1 AND s.kind = 'standard' AND s.expires_at > ?2
                AND s.last_seen_at + s.idle_timeout > ?2 AND NOT u.disabled
                AND starts_with(s.method, ?3)
                AND EXISTS (SELECT 1 FROM sso_identities i
                             WHERE i.user_id = s.user_id
                               AND ?3 || i.provider_id = s.method)",
            params![hash, now, session_method_sso("")],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// The live, non-recovery sessions that can open mail (a WeMailIt password,
/// a Mailbox Login or a single sign-on sign-in) of enabled people, seen at or
/// after `since` or among `open` (token hashes of sessions with a mail window
/// open), with their user and origin: who background sync works for.
/// Only `user`'s when given. A single sign-on session reaches only the linked
/// mailboxes at the Mail Server (the caller's rule).
///
/// # Errors
///
/// Database errors.
pub fn recent_mail_sessions<S: std::hash::BuildHasher>(
    conn: &Conn,
    since: i64,
    open: &std::collections::HashSet<[u8; 32], S>,
    now: i64,
    user: Option<i64>,
) -> Result<Vec<(User, SessionOrigin)>> {
    let n = USER_COL_COUNT;
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS}, s.method, s.verified_endpoint, s.last_seen_at, s.token_hash
           FROM sessions s JOIN users u ON u.id = s.user_id
          WHERE s.kind = 'standard' AND s.expires_at > ?1
            AND s.last_seen_at + s.idle_timeout > ?1
            AND NOT u.disabled
            AND (s.method IN (?2, ?3)
                 OR (starts_with(s.method, ?5)
                     AND EXISTS (SELECT 1 FROM sso_identities i
                                  WHERE i.user_id = s.user_id
                                    AND ?5 || i.provider_id = s.method)))
            AND (?4::bigint IS NULL OR u.id = ?4)
          ORDER BY u.id"
    ))?;
    let rows = stmt
        .query_map(
            params![
                now,
                SESSION_METHOD_LOCAL,
                SESSION_METHOD_MAILBOX,
                user,
                session_method_sso("")
            ],
            |r| {
                Ok((
                    user_from_row(r)?,
                    SessionOrigin {
                        method: r.get(n)?,
                        verified_endpoint: r.get(n + 1)?,
                    },
                    r.get::<i64>(n + 2)?,
                    r.get::<Vec<u8>>(n + 3)?,
                ))
            },
        )?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .filter(|(_, _, seen, hash)| *seen >= since || open.contains(hash.as_slice()))
        .map(|(u, origin, _, _)| Ok((build_user(u)?, origin)))
        .collect()
}

/// Records which IMAP server checked the password of a (Mailbox Login) session.
///
/// # Errors
///
/// Database errors.
pub fn set_session_verified_endpoint(
    conn: &Conn,
    hash: &[u8],
    endpoint: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET verified_endpoint = ?2 WHERE token_hash = ?1",
        params![hash, endpoint],
    )?;
    Ok(())
}

/// Deletes the sessions (and pending sign-ins) of one user signed in with
/// `method` and created before `created_before`. Returns how many sessions were
/// deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_method_sessions_before(
    conn: &Conn,
    user_id: i64,
    method: &str,
    created_before: i64,
) -> Result<usize> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1 AND method = ?2 AND created_at < ?3",
        params![user_id, method, created_before],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND method = ?2 AND created_at < ?3",
        params![user_id, method, created_before],
    )?)
}

/// Deletes every session that was signed in with `method` (an exact method, or with
/// `prefix = true` every method starting with it), except the session `keep`, and
/// every pending sign-in with that method. Returns how many sessions were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_method_sessions(
    conn: &Conn,
    method: &str,
    prefix: bool,
    keep: &[u8],
) -> Result<usize> {
    if prefix {
        conn.execute(
            "DELETE FROM pending_sign_ins WHERE starts_with(method, ?1)",
            params![method],
        )?;
    } else {
        conn.execute(
            "DELETE FROM pending_sign_ins WHERE method = ?1",
            params![method],
        )?;
    }
    let n = if prefix {
        conn.execute(
            "DELETE FROM sessions WHERE starts_with(method, ?1) AND token_hash != ?2",
            params![method, keep],
        )?
    } else {
        conn.execute(
            "DELETE FROM sessions WHERE method = ?1 AND token_hash != ?2",
            params![method, keep],
        )?
    };
    Ok(n)
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// The general settings, defaults if never saved.
///
/// # Errors
///
/// Database or JSON errors.
pub fn general(conn: &Conn) -> Result<GeneralSettings> {
    let json: Option<String> = conn
        .query_row(
            "SELECT settings FROM server_settings WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    json.map_or_else(
        || Ok(GeneralSettings::default()),
        |j| Ok(serde_json::from_str(&j)?),
    )
}

/// Saves the general settings.
///
/// # Errors
///
/// Database or JSON errors.
pub fn put_general(conn: &Conn, g: &GeneralSettings, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO server_settings (id, settings, updated_at) VALUES (1, ?1, ?2)
         ON CONFLICT (id) DO UPDATE SET settings = excluded.settings, updated_at = excluded.updated_at",
        params![serde_json::to_string(g)?, now],
    )?;
    Ok(())
}

/// Secret slot of the Mailcow API key.
pub const MAILCOW_API_KEY: &str = "mail_server/mailcow_api_key";

/// The SSO client secret slot of a provider.
pub fn sso_secret_name(public_id: &str) -> String {
    format!("sso_provider/{public_id}/client_secret")
}

/// The configured mail server.
///
/// # Errors
///
/// Database or JSON errors.
pub fn mail_server(conn: &Conn) -> Result<Option<MailServer>> {
    let row = conn
        .query_row(
            "SELECT kind, mailcow_host, imap, smtp, sieve_host, dav_url FROM mail_server WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<Option<String>>(1)?,
                    r.get::<Option<String>>(2)?,
                    r.get::<Option<String>>(3)?,
                    r.get::<Option<String>>(4)?,
                    r.get::<Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((kind, host, imap, smtp, sieve_host, dav_url)) = row else {
        return Ok(None);
    };
    Ok(Some(match kind.as_str() {
        "mailcow" => MailServer::Mailcow {
            host: host.ok_or_else(|| anyhow!("mailcow host missing"))?,
        },
        _ => MailServer::Other {
            imap: serde_json::from_str::<Endpoint>(&imap.ok_or_else(|| anyhow!("imap missing"))?)?,
            smtp: serde_json::from_str::<Endpoint>(&smtp.ok_or_else(|| anyhow!("smtp missing"))?)?,
            sieve_host,
            dav_url,
        },
    }))
}

/// Saves the mail server.
///
/// # Errors
///
/// Database or JSON errors.
pub fn put_mail_server(conn: &Conn, m: &MailServer, now: i64) -> Result<()> {
    let (kind, host, imap, smtp, sieve, dav) = match m {
        MailServer::Mailcow { host } => ("mailcow", Some(host.clone()), None, None, None, None),
        MailServer::Other {
            imap,
            smtp,
            sieve_host,
            dav_url,
        } => (
            "other",
            None,
            Some(serde_json::to_string(imap)?),
            Some(serde_json::to_string(smtp)?),
            sieve_host.clone(),
            dav_url.clone(),
        ),
    };
    conn.execute(
        // Replaces the whole row, as SQLite's `INSERT OR REPLACE` did: the private
        // network statement goes back to its default and must be made again.
        "INSERT INTO mail_server (id, kind, mailcow_host, imap, smtp, sieve_host, dav_url, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (id) DO UPDATE SET kind = excluded.kind,
             mailcow_host = excluded.mailcow_host, imap = excluded.imap, smtp = excluded.smtp,
             sieve_host = excluded.sieve_host, dav_url = excluded.dav_url,
             updated_at = excluded.updated_at, private_network = FALSE",
        params![kind, host, imap, smtp, sieve, dav, now],
    )?;
    Ok(())
}

/// Whether the administrator stated that the Mail Server is on a private network
/// (`false` without a Mail Server).
///
/// # Errors
///
/// Database errors.
pub fn mail_server_private_network(conn: &Conn) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT private_network FROM mail_server WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Sets [`mail_server_private_network`] (no effect without a Mail Server).
///
/// # Errors
///
/// Database errors.
pub fn set_mail_server_private_network(conn: &Conn, private_network: bool) -> Result<()> {
    conn.execute(
        "UPDATE mail_server SET private_network = ?1 WHERE id = 1",
        params![private_network],
    )?;
    Ok(())
}

/// Removes the mail server and its API key.
///
/// # Errors
///
/// Database errors.
pub fn delete_mail_server(conn: &Conn) -> Result<()> {
    conn.execute("DELETE FROM mail_server", [])?;
    delete_secret(conn, MAILCOW_API_KEY)
}

/// Stored sign-in method settings (providers are separate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSignIn {
    /// Local Accounts.
    pub local: LocalAccountsSettings,
    /// Mailbox Login.
    pub mailbox: MailboxLoginSettings,
    /// SSO on.
    pub sso_enabled: bool,
    /// Administrators may sign in through SSO.
    pub sso_allow_administrators: bool,
}

#[derive(serde::Deserialize, Serialize)]
struct SsoSettings {
    enabled: bool,
    #[serde(default)]
    allow_administrators: bool,
}

/// The stored sign-in settings, or `None` before setup.
///
/// # Errors
///
/// Database or JSON errors.
pub fn sign_in(conn: &Conn) -> Result<Option<StoredSignIn>> {
    let get = |m: &str| -> Result<Option<String>> {
        Ok(conn
            .query_row(
                "SELECT settings FROM sign_in_methods WHERE method = ?1",
                params![m],
                |r| r.get(0),
            )
            .optional()?)
    };
    let (Some(l), Some(m), Some(s)) = (
        get("local_accounts")?,
        get("mailbox_login")?,
        get("single_sign_on")?,
    ) else {
        return Ok(None);
    };
    let sso: SsoSettings = serde_json::from_str(&s)?;
    Ok(Some(StoredSignIn {
        local: serde_json::from_str(&l)?,
        mailbox: serde_json::from_str(&m)?,
        sso_enabled: sso.enabled,
        sso_allow_administrators: sso.allow_administrators,
    }))
}

/// Saves the sign-in settings.
///
/// # Errors
///
/// Database or JSON errors.
pub fn put_sign_in(conn: &Conn, s: &StoredSignIn, now: i64) -> Result<()> {
    let put = |m: &str, json: String| -> Result<()> {
        conn.execute(
            "INSERT INTO sign_in_methods (method, settings, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (method) DO UPDATE SET settings = excluded.settings, updated_at = excluded.updated_at",
            params![m, json, now],
        )?;
        Ok(())
    };
    put("local_accounts", serde_json::to_string(&s.local)?)?;
    put("mailbox_login", serde_json::to_string(&s.mailbox)?)?;
    put(
        "single_sign_on",
        serde_json::to_string(&SsoSettings {
            enabled: s.sso_enabled,
            allow_administrators: s.sso_allow_administrators,
        })?,
    )
}

/// A stored SSO provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProvider {
    /// Public id.
    pub public_id: String,
    /// Slug.
    pub slug: String,
    /// Preset.
    pub provider_type: SsoProviderType,
    /// Button name.
    pub button_name: String,
    /// Issuer.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Scopes.
    pub scopes: Vec<String>,
    /// Email claim.
    pub email_claim: String,
    /// Admin group.
    pub admin_group: Option<String>,
    /// Users group.
    pub users_group: Option<String>,
    /// New people policy.
    pub new_people: NewPeoplePolicy,
    /// Require verified email.
    pub require_verified_email: bool,
    /// The issuer host may resolve to private addresses.
    pub private_network: bool,
    /// How its people get their mailbox.
    pub mail_access: MailAccess,
    /// Since when that is [`MailAccess::Automatic`]. Kept by
    /// [`upsert_provider`], which does not read it from here.
    pub mail_automatic_since: Option<i64>,
}

fn enum_to_str<T: Serialize>(v: &T) -> Result<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        _ => Err(anyhow!("enum did not serialise to a string")),
    }
}

fn enum_from_str<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        s.to_owned(),
    ))?)
}

/// The SSO providers in button order.
///
/// # Errors
///
/// Database or JSON errors.
pub fn providers(conn: &Conn) -> Result<Vec<StoredProvider>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, slug, provider_type, button_name, issuer, client_id, scopes,
                email_claim, admin_group, new_people, require_verified_email, private_network,
                mail_access, mail_automatic_since, users_group
         FROM sso_providers ORDER BY position, id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<String>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
                r.get::<String>(3)?,
                r.get::<String>(4)?,
                r.get::<String>(5)?,
                r.get::<String>(6)?,
                r.get::<String>(7)?,
                r.get::<Option<String>>(8)?,
                r.get::<String>(9)?,
                r.get::<bool>(10)?,
                r.get::<bool>(11)?,
                r.get::<String>(12)?,
                r.get::<Option<i64>>(13)?,
                r.get::<Option<String>>(14)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|t| {
            Ok(StoredProvider {
                public_id: t.0,
                slug: t.1,
                provider_type: enum_from_str(&t.2)?,
                button_name: t.3,
                issuer: t.4,
                client_id: t.5,
                scopes: t
                    .6
                    .split(' ')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
                email_claim: t.7,
                admin_group: t.8,
                users_group: t.14,
                new_people: enum_from_str(&t.9)?,
                require_verified_email: t.10,
                private_network: t.11,
                mail_access: enum_from_str(&t.12)?,
                mail_automatic_since: t.13,
            })
        })
        .collect()
}

/// Inserts or updates a provider (by public id) at `position`.
///
/// # Errors
///
/// Database or JSON errors.
pub fn upsert_provider(conn: &Conn, p: &StoredProvider, position: i64, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name, issuer,
             client_id, scopes, email_claim, admin_group, new_people, require_verified_email,
             private_network, created_at, updated_at, mail_access, mail_automatic_since,
             users_group)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?14, ?13, ?13, ?15,
                 CASE WHEN ?15 = 'automatic' THEN ?13::bigint END, ?16)
         ON CONFLICT (public_id) DO UPDATE SET
             position = excluded.position, provider_type = excluded.provider_type,
             button_name = excluded.button_name, issuer = excluded.issuer,
             client_id = excluded.client_id, scopes = excluded.scopes,
             email_claim = excluded.email_claim, admin_group = excluded.admin_group,
             new_people = excluded.new_people,
             require_verified_email = excluded.require_verified_email,
             private_network = excluded.private_network,
             users_group = excluded.users_group,
             mail_access = excluded.mail_access,
             mail_automatic_since = CASE
                 WHEN excluded.mail_access <> 'automatic' THEN NULL
                 WHEN sso_providers.mail_access = 'automatic'
                     THEN sso_providers.mail_automatic_since
                 ELSE excluded.mail_automatic_since END,
             updated_at = excluded.updated_at",
        params![
            p.public_id,
            p.slug,
            position,
            enum_to_str(&p.provider_type)?,
            p.button_name,
            p.issuer,
            p.client_id,
            p.scopes.join(" "),
            p.email_claim,
            p.admin_group,
            enum_to_str(&p.new_people)?,
            p.require_verified_email,
            now,
            p.private_network,
            enum_to_str(&p.mail_access)?,
            p.users_group
        ],
    )?;
    Ok(())
}

/// Whether `method` is single sign-on through a provider whose groups decide who
/// gets in ([`NewPeoplePolicy::GroupMembers`]).
///
/// # Errors
///
/// Database errors.
pub fn groups_decide(conn: &Conn, method: &str) -> Result<bool> {
    let prefix = session_method_sso("");
    let Some(provider) = method.strip_prefix(prefix.as_str()) else {
        return Ok(false);
    };
    Ok(conn
        .query_row(
            "SELECT 1 FROM sso_providers WHERE public_id = ?1 AND new_people = ?2",
            params![provider, enum_to_str(&NewPeoplePolicy::GroupMembers)?],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Ends the sessions of sign-in `method` at `latest` unless they end sooner.
///
/// # Errors
///
/// Database errors.
pub fn shorten_method_sessions(conn: &Conn, method: &str, latest: i64) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE sessions SET expires_at = ?2 WHERE method = ?1 AND expires_at > ?2",
        params![method, latest],
    )?)
}

/// Records whether the last sign-in through a provider whose groups decide had no
/// list of groups (`missing_at`), for the notice on its card.
///
/// # Errors
///
/// Database errors.
pub fn set_groups_missing(conn: &Conn, provider_id: &str, missing_at: Option<i64>) -> Result<()> {
    conn.execute(
        "UPDATE sso_providers SET groups_missing_at = ?2
          WHERE public_id = ?1 AND groups_missing_at IS DISTINCT FROM ?2",
        params![provider_id, missing_at],
    )?;
    Ok(())
}

/// When the last sign-in through a provider had no list of groups (see
/// [`set_groups_missing`]).
///
/// # Errors
///
/// Database errors.
pub fn groups_missing_at(conn: &Conn, provider_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT groups_missing_at FROM sso_providers WHERE public_id = ?1",
            params![provider_id],
            |r| r.get::<Option<i64>>(0),
        )
        .optional()?
        .flatten())
}

/// Deletes a provider, its client secret and its identity links (they could
/// never match again; the people stay). Its permissions to re-link and link
/// history go with it (database triggers). Returns how many links were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_provider(conn: &Conn, public_id: &str) -> Result<usize> {
    take_group_administrators(conn, public_id, None)?;
    let links = conn.execute(
        "DELETE FROM sso_identities WHERE provider_id = ?1",
        params![public_id],
    )?;
    conn.execute(
        "DELETE FROM sso_providers WHERE public_id = ?1",
        params![public_id],
    )?;
    delete_secret(conn, &sso_secret_name(public_id))?;
    Ok(links)
}

// ---------------------------------------------------------------------------
// Single sign-on identities
// ---------------------------------------------------------------------------

/// `users.origin` of people created by single sign-on.
pub const ORIGIN_SINGLE_SIGN_ON: &str = "single_sign_on";

/// Which identity at which provider: the provider (public id), and the issuer,
/// client id and subject the identity was issued under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoIdentity<'a> {
    /// Provider public id.
    pub provider_id: &'a str,
    /// Issuer (`iss`).
    pub issuer: &'a str,
    /// Client id.
    pub client_id: &'a str,
    /// Subject (`sub`).
    pub subject: &'a str,
}

/// The person linked to `id`, if any. Matched on all four parts, never on email.
///
/// # Errors
///
/// Database errors.
pub fn sso_identity_user(conn: &Conn, id: &SsoIdentity<'_>) -> Result<Option<User>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS} FROM sso_identities i JOIN users u ON u.id = i.user_id
                 WHERE i.provider_id = ?1 AND i.issuer = ?2 AND i.client_id = ?3 AND i.subject = ?4"
            ),
            params![id.provider_id, id.issuer, id.client_id, id.subject],
            user_from_row,
        )
        .optional()?;
    row.map(build_user).transpose()
}

/// Whether an administrator removed the link of `id` (Remove Link) and nothing
/// has cleared that since (a new link of the identity, such as a used re-link
/// permission, or removing the provider). Such an identity is not made a new person
/// automatically.
///
/// # Errors
///
/// Database errors.
pub fn sso_identity_removed(conn: &Conn, id: &SsoIdentity<'_>) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_removed_identities
                         WHERE provider_id = ?1 AND issuer = ?2 AND client_id = ?3
                           AND subject = ?4)",
        params![id.provider_id, id.issuer, id.client_id, id.subject],
        |r| r.get(0),
    )?)
}

/// Records that `id` was used to sign in.
///
/// # Errors
///
/// Database errors.
pub fn touch_sso_identity(conn: &Conn, id: &SsoIdentity<'_>, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE sso_identities SET last_used_at = ?5
         WHERE provider_id = ?1 AND issuer = ?2 AND client_id = ?3 AND subject = ?4",
        params![id.provider_id, id.issuer, id.client_id, id.subject, now],
    )?;
    Ok(())
}

/// Why [`create_sso_user`] did not create a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoCreateRefused {
    /// A person with this email address exists. It is never linked automatically.
    EmailTaken,
    /// `max_created` people were already created by single sign-on.
    Limit,
}

/// Creates a person (role `user`, no WeMailIt password, origin
/// [`ORIGIN_SINGLE_SIGN_ON`]) linked to `id`, unless a person with that email
/// address exists or the limit on people created this way is reached (a
/// provisional person counts while it exists: it holds its claim). Call inside a
/// transaction after [`sso_identity_user`] found nobody. With `provisional`, the
/// person can only finish the sign-in that created them ([`finish_provisional`]).
///
/// # Errors
///
/// Database errors.
#[allow(clippy::too_many_arguments)]
pub fn create_sso_user(
    conn: &Conn,
    id: &SsoIdentity<'_>,
    new_public_id: &str,
    email: &str,
    name: &str,
    max_created: u32,
    provisional: bool,
    now: i64,
) -> Result<std::result::Result<User, SsoCreateRefused>> {
    if user_with_password(conn, email)?.is_some() {
        return Ok(Err(SsoCreateRefused::EmailTaken));
    }
    let created: i64 = conn.query_row(
        "SELECT COUNT(*) FROM users WHERE origin = ?1",
        params![ORIGIN_SINGLE_SIGN_ON],
        |r| r.get(0),
    )?;
    if created >= i64::from(max_created) {
        return Ok(Err(SsoCreateRefused::Limit));
    }
    let user_id: i64 = conn.query_row(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at,
                            updated_at, origin, provisional)
         VALUES (?1, ?2, ?3, 'user', FALSE, ?4, ?4, ?5, ?6) RETURNING id",
        params![
            new_public_id,
            email,
            name,
            now,
            ORIGIN_SINGLE_SIGN_ON,
            provisional
        ],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![user_id, id.provider_id, id.issuer, id.client_id, id.subject, now],
    )?;
    user_by_id(conn, user_id)?
        .map(Ok)
        .ok_or_else(|| anyhow!("the person just created is missing"))
}

/// Deletes every identity link of a provider (its issuer or client id changed).
/// The people stay; for each, `sso_link_history` keeps when they last signed in
/// and when the link was removed (for the Single Sign-On page). Returns how many
/// links were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_sso_identities(conn: &Conn, provider_id: &str, now: i64) -> Result<usize> {
    take_group_administrators(conn, provider_id, None)?;
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, last_sign_in_at, unlinked_at)
         SELECT user_id, provider_id, last_used_at, ?2::bigint FROM sso_identities WHERE provider_id = ?1
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             last_sign_in_at = COALESCE(excluded.last_sign_in_at, sso_link_history.last_sign_in_at),
             unlinked_at = excluded.unlinked_at,
             unlinked_by_person = FALSE,
             relink_cancelled_at = NULL,
             relink_cancelled_by = NULL",
        params![provider_id, now],
    )?;
    Ok(conn.execute(
        "DELETE FROM sso_identities WHERE provider_id = ?1",
        params![provider_id],
    )?)
}

/// Whether a person was created by single sign-on or has an identity link.
/// Such a person is never signed in by Mailbox Login (email match).
///
/// # Errors
///
/// Database errors.
pub fn user_has_sso_identity(conn: &Conn, user_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_identities WHERE user_id = ?1)
             OR EXISTS (SELECT 1 FROM users WHERE id = ?1 AND origin = ?2)",
        params![user_id, ORIGIN_SINGLE_SIGN_ON],
        |r| r.get(0),
    )?)
}

/// Moves a provider's identity links, and the mailboxes connected for them, from
/// `old_issuer` to `new_issuer`, when the
/// issuer setting changed only in a way that names the same issuer (a trailing
/// `/`). Returns how many links moved.
///
/// # Errors
///
/// Database errors.
pub fn rename_sso_identity_issuer(
    conn: &Conn,
    provider_id: &str,
    old_issuer: &str,
    new_issuer: &str,
) -> Result<usize> {
    // SQLite's `UPDATE OR REPLACE`: a row already recorded under the new issuer
    // for the same identity gives way to the one being moved.
    conn.execute(
        "DELETE FROM sso_removed_identities d
          WHERE d.provider_id = ?1 AND d.issuer = ?3 AND ?2::text <> ?3::text
            AND EXISTS (SELECT 1 FROM sso_removed_identities o
                         WHERE o.provider_id = ?1 AND o.issuer = ?2
                           AND o.client_id = d.client_id AND o.subject = d.subject)",
        params![provider_id, old_issuer, new_issuer],
    )?;
    conn.execute(
        "UPDATE sso_removed_identities SET issuer = ?3 WHERE provider_id = ?1 AND issuer = ?2",
        params![provider_id, old_issuer, new_issuer],
    )?;
    for table in ["sso_mailboxes", "sso_mail_sign_ins"] {
        conn.execute(
            &format!("UPDATE {table} SET issuer = ?3 WHERE provider_id = ?1 AND issuer = ?2"),
            params![provider_id, old_issuer, new_issuer],
        )?;
    }
    Ok(conn.execute(
        "UPDATE sso_identities SET issuer = ?3 WHERE provider_id = ?1 AND issuer = ?2",
        params![provider_id, old_issuer, new_issuer],
    )?)
}

/// How many identity links a provider has (also: how many an issuer or client
/// id change would remove).
///
/// # Errors
///
/// Database errors.
pub fn sso_identity_count(conn: &Conn, provider_id: &str) -> Result<i64> {
    // A provisional person's link is not counted: nobody has signed in with it yet.
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sso_identities i JOIN users u ON u.id = i.user_id
          WHERE i.provider_id = ?1 AND NOT u.provisional",
        params![provider_id],
        |r| r.get(0),
    )?)
}

/// Makes a person an administrator because the administrators group of
/// `provider_id` names them. Every session and pending sign-in they had ends: it
/// was opened under the rules for people (two-step verification may be asked of
/// administrators only). Returns whether it did: never for somebody who is an
/// administrator already, is still joining, or has a WeMailIt password (which
/// would keep the role after they leave the group).
///
/// # Errors
///
/// Database errors.
pub fn give_group_administrator(
    conn: &Conn,
    user_id: i64,
    provider_id: &str,
    now: i64,
) -> Result<bool> {
    let given = conn.execute(
        "UPDATE users SET role = 'administrator', sso_admin_provider = ?2, updated_at = ?3
          WHERE id = ?1 AND role = 'user' AND NOT provisional
            AND NOT EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = users.id)",
        params![user_id, provider_id, now],
    )?;
    if given == 0 {
        return Ok(false);
    }
    delete_user_sessions(conn, user_id)?;
    delete_user_trusted_browsers(conn, user_id)?;
    Ok(true)
}

/// Takes the administrator role away from everyone (or from `user_id` only)
/// who has it through the administrators group of `provider_id`. The role is
/// read with every request, so their open sessions are a person's at once.
/// Administrators who got the role any other way are never touched. Returns how
/// many lost it.
///
/// # Errors
///
/// Database errors.
pub fn take_group_administrators(
    conn: &Conn,
    provider_id: &str,
    user_id: Option<i64>,
) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE users SET role = 'user', sso_admin_provider = NULL
          WHERE sso_admin_provider = ?1 AND (?2::bigint IS NULL OR id = ?2::bigint)",
        params![provider_id, user_id],
    )?)
}

/// The addresses of everyone who has the administrator role through the
/// administrators group of `provider_id`, in order (for the audit log).
///
/// # Errors
///
/// Database errors.
pub fn group_administrators(conn: &Conn, provider_id: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT email FROM users WHERE sso_admin_provider = ?1 ORDER BY email")?;
    let rows = stmt.query_map(params![provider_id], |r| r.get(0))?;
    Ok(rows.collect::<wemailit_sql::Result<Vec<String>>>()?)
}

/// Whether `target` is out of reach of the administrator `actor_id`: an
/// administrator through a provider's group cannot block, sign out for good or
/// recover one who is not, nor lock or unlink their desktop apps. So whoever runs the provider can never lock out or
/// take over the administrator WeMailIt was set up with, and one always remains.
///
/// # Errors
///
/// Database errors.
pub fn out_of_group_reach(conn: &Conn, actor_id: i64, target: &User) -> Result<bool> {
    if target.role != Role::Administrator || target.sso_admin_provider.is_some() {
        return Ok(false);
    }
    // Somebody who lost the role since their request was let in reaches nobody.
    Ok(user_by_id(conn, actor_id)?
        .is_none_or(|a| a.role != Role::Administrator || a.sso_admin_provider.is_some()))
}

/// Ends every single sign-on session and pending sign-in of administrators
/// (administrators may no longer use single sign-on), except of those a
/// provider's administrators group made administrators. Returns how many sessions.
///
/// # Errors
///
/// Database errors.
pub fn delete_administrator_sso_sessions(conn: &Conn) -> Result<usize> {
    let prefix = session_method_sso("");
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE starts_with(method, ?1)
           AND user_id IN (SELECT id FROM users
                            WHERE role = 'administrator' AND sso_admin_provider IS NULL)",
        params![prefix],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE starts_with(method, ?1)
           AND user_id IN (SELECT id FROM users
                            WHERE role = 'administrator' AND sso_admin_provider IS NULL)",
        params![prefix],
    )?)
}

/// Records when a provider's issuer or client id was changed by an administrator.
///
/// # Errors
///
/// Database errors.
pub fn mark_provider_identity_changed(
    conn: &Conn,
    provider_id: &str,
    issuer: bool,
    client_id: bool,
    now: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE sso_providers SET
             issuer_changed_at = CASE WHEN ?2 THEN ?4 ELSE issuer_changed_at END,
             client_id_changed_at = CASE WHEN ?3 THEN ?4 ELSE client_id_changed_at END
         WHERE public_id = ?1",
        params![provider_id, issuer, client_id, now],
    )?;
    Ok(())
}

/// When a provider's issuer and client id were last changed.
///
/// # Errors
///
/// Database errors.
pub fn provider_identity_changes(
    conn: &Conn,
    provider_id: &str,
) -> Result<(Option<i64>, Option<i64>)> {
    Ok(conn
        .query_row(
            "SELECT issuer_changed_at, client_id_changed_at FROM sso_providers WHERE public_id = ?1",
            params![provider_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None)))
}

// ---------------------------------------------------------------------------
// Single sign-on re-link
// ---------------------------------------------------------------------------

/// How long an administrator's permission to re-link lasts.
pub const RELINK_SECONDS: i64 = 7 * 24 * 3600;

/// An unexpired permission to re-link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelinkAllowance {
    /// Email address of the administrator who allowed it.
    pub created_by: String,
    /// When.
    pub created_at: i64,
    /// Until when it can be used.
    pub expires_at: i64,
}

/// One person on the Single Sign-On page of a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoPersonRow {
    /// The person.
    pub user: User,
    /// They have a WeMailIt password.
    pub has_password: bool,
    /// `users.origin`.
    pub origin: Option<String>,
    /// Their link to this provider: when it was made, and whether by a re-link.
    pub link: Option<(i64, bool)>,
    /// Last sign-in through this provider (the link's, or the one kept when the
    /// link was removed).
    pub last_sign_in_at: Option<i64>,
    /// When their link to this provider was last removed.
    pub unlinked_at: Option<i64>,
    /// When a re-link was last cancelled, and by whom.
    pub relink_cancelled: Option<(i64, String)>,
    /// An unexpired permission to re-link.
    pub allowance: Option<RelinkAllowance>,
}

/// Why a person cannot be allowed to re-link (or use a permission to).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelinkRefused {
    /// Not created by single sign-on (Local Accounts, Mailbox Login, setup).
    NotSingleSignOn,
    /// They have a WeMailIt password.
    HasPassword,
    /// Disabled.
    Disabled,
    /// Already linked to this provider.
    Linked,
    /// Linked to another provider: they sign in with that one.
    LinkedElsewhere,
    /// Their link to this provider was never removed (they were never linked to
    /// it, or nothing records it).
    NeverLinked,
    /// An administrator, and "Allow Administrators" is off.
    Administrator,
}

/// Deletes expired permissions to re-link. Returns how many.
///
/// # Errors
///
/// Database errors.
pub fn delete_expired_relink_allowances(conn: &Conn, now: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM sso_relink_allowances WHERE expires_at <= ?1",
        params![now],
    )?)
}

/// The people of one provider's Single Sign-On page: everyone not disabled who is
/// linked to it or may re-link to it, and everyone created by single sign-on
/// whose link to it an administrator removed and who has no link to any
/// provider, and everyone with a WeMailIt password whose link to it an
/// administrator removed (security review M2: they need a permission to link
/// it again from Settings → Sign-In Methods). By name. A person's own Unlink is not shown
/// as a removal: their `unlinked_at` is `None`.
///
/// # Errors
///
/// Database errors.
pub fn sso_people(conn: &Conn, provider_id: &str, now: i64) -> Result<Vec<SsoPersonRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS},
                EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id), u.origin,
                i.created_at, i.relinked, i.last_used_at,
                h.last_sign_in_at,
                CASE WHEN h.unlinked_by_person THEN NULL ELSE h.unlinked_at END,
                h.relink_cancelled_at, h.relink_cancelled_by,
                a.created_by, a.created_at, a.expires_at
           FROM users u
           LEFT JOIN sso_identities i ON i.user_id = u.id AND i.provider_id = ?1
           LEFT JOIN sso_link_history h ON h.user_id = u.id AND h.provider_id = ?1
           LEFT JOIN sso_relink_allowances a
                  ON a.user_id = u.id AND a.provider_id = ?1 AND a.expires_at > ?2
          WHERE NOT u.disabled AND NOT u.provisional
            AND (i.id IS NOT NULL OR a.id IS NOT NULL
                 OR (h.unlinked_at IS NOT NULL AND NOT h.unlinked_by_person
                     AND (EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id)
                          OR (u.origin = ?3
                              AND NOT EXISTS (SELECT 1 FROM sso_identities o
                                               WHERE o.user_id = u.id)))))
          ORDER BY translate(u.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\", u.id"
    ))?;
    let n = USER_COL_COUNT;
    let rows = stmt
        .query_map(params![provider_id, now, ORIGIN_SINGLE_SIGN_ON], |r| {
            let linked_at: Option<i64> = r.get(n + 2)?;
            let relinked: Option<bool> = r.get(n + 3)?;
            let link_used: Option<i64> = r.get(n + 4)?;
            let kept_sign_in: Option<i64> = r.get(n + 5)?;
            let unlinked_at: Option<i64> = r.get(n + 6)?;
            let cancelled_at: Option<i64> = r.get(n + 7)?;
            let cancelled_by: Option<String> = r.get(n + 8)?;
            let allowed_by: Option<String> = r.get(n + 9)?;
            let allowed_at: Option<i64> = r.get(n + 10)?;
            let expires_at: Option<i64> = r.get(n + 11)?;
            Ok((
                user_from_row(r)?,
                r.get::<bool>(n)?,
                r.get::<Option<String>>(n + 1)?,
                linked_at.map(|at| (at, relinked.unwrap_or(false))),
                if linked_at.is_some() {
                    link_used
                } else {
                    kept_sign_in
                },
                unlinked_at,
                cancelled_at.zip(cancelled_by),
                match (allowed_by, allowed_at, expires_at) {
                    (Some(created_by), Some(created_at), Some(expires_at)) => {
                        Some(RelinkAllowance {
                            created_by,
                            created_at,
                            expires_at,
                        })
                    }
                    _ => None,
                },
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|t| {
            Ok(SsoPersonRow {
                user: build_user(t.0)?,
                has_password: t.1,
                origin: t.2,
                link: t.3,
                last_sign_in_at: t.4,
                unlinked_at: t.5,
                relink_cancelled: t.6,
                allowance: t.7,
            })
        })
        .collect()
}

/// Why `user` cannot re-link to `provider_id` now, if anything stands in the way.
///
/// # Errors
///
/// Database errors.
pub fn relink_refused(
    conn: &Conn,
    user: &User,
    provider_id: &str,
    allow_administrators: bool,
) -> Result<Option<RelinkRefused>> {
    let (password, origin): (bool, Option<String>) = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id), u.origin
           FROM users u WHERE u.id = ?1",
        params![user.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (linked, linked_elsewhere, unlinked): (bool, bool, bool) = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_identities WHERE user_id = ?1 AND provider_id = ?2),
                EXISTS (SELECT 1 FROM sso_identities WHERE user_id = ?1 AND provider_id <> ?2),
                EXISTS (SELECT 1 FROM sso_link_history
                         WHERE user_id = ?1 AND provider_id = ?2 AND unlinked_at IS NOT NULL)",
        params![user.id, provider_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(if origin.as_deref() != Some(ORIGIN_SINGLE_SIGN_ON) {
        Some(RelinkRefused::NotSingleSignOn)
    } else if password {
        Some(RelinkRefused::HasPassword)
    } else if user.disabled {
        Some(RelinkRefused::Disabled)
    } else if linked {
        Some(RelinkRefused::Linked)
    } else if linked_elsewhere {
        Some(RelinkRefused::LinkedElsewhere)
    } else if !unlinked {
        Some(RelinkRefused::NeverLinked)
    } else if user.role == Role::Administrator && !allow_administrators {
        Some(RelinkRefused::Administrator)
    } else {
        None
    })
}

/// Why an administrator cannot allow `user` to re-link to `provider_id` now:
/// [`relink_refused`], except that a person with a WeMailIt password whose
/// link an administrator removed (see [`links::removed_by_administrator`]) may
/// be allowed, also without single sign-on origin or with another link:
/// for them the permission is what lets them link it again themselves
/// (Settings → Sign-In Methods). A single sign-on sign-in still uses only
/// permissions [`relink_refused`] allows.
///
/// # Errors
///
/// Database errors.
pub fn relink_grant_refused(
    conn: &Conn,
    user: &User,
    provider_id: &str,
    allow_administrators: bool,
) -> Result<Option<RelinkRefused>> {
    let strict = relink_refused(conn, user, provider_id, allow_administrators)?;
    match strict {
        // Only someone with a WeMailIt password can link it themselves (from a
        // password session); for anyone else the permission would do nothing.
        Some(
            RelinkRefused::NotSingleSignOn
            | RelinkRefused::HasPassword
            | RelinkRefused::LinkedElsewhere,
        ) if links::removed_by_administrator(conn, user.id, provider_id)? => {
            let (linked, password): (bool, bool) = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM sso_identities WHERE user_id = ?1 AND provider_id = ?2),
                        EXISTS (SELECT 1 FROM password_credentials WHERE user_id = ?1)",
                params![user.id, provider_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !password {
                return Ok(strict);
            }
            Ok(if user.disabled {
                Some(RelinkRefused::Disabled)
            } else if linked {
                Some(RelinkRefused::Linked)
            } else if user.role == Role::Administrator && !allow_administrators {
                Some(RelinkRefused::Administrator)
            } else {
                None
            })
        }
        other => Ok(other),
    }
}

/// Allows `user` to re-link to `provider` once within [`RELINK_SECONDS`], under
/// the provider's current issuer and client id (replacing an earlier permission).
/// The caller has checked [`relink_refused`]. Returns the expiry.
///
/// # Errors
///
/// Database errors.
pub fn allow_relink(
    conn: &Conn,
    provider: &StoredProvider,
    user: &User,
    by: &User,
    now: i64,
) -> Result<i64> {
    let expires_at = now + RELINK_SECONDS;
    conn.execute(
        "INSERT INTO sso_relink_allowances (user_id, provider_id, issuer, client_id, created_by,
                                            created_by_user_id, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (provider_id, user_id) DO UPDATE SET
             issuer = excluded.issuer, client_id = excluded.client_id,
             created_by = excluded.created_by, created_by_user_id = excluded.created_by_user_id,
             created_at = excluded.created_at, expires_at = excluded.expires_at",
        params![
            user.id,
            provider.public_id,
            provider.issuer,
            provider.client_id,
            by.email,
            by.id,
            now,
            expires_at
        ],
    )?;
    // The removed identity stays blocked: only a real new link of it clears the
    // block (the `sso_removed_identities_linked` trigger), so a permission that is
    // cancelled or expires unused leaves "Create Automatically" refusing it.
    Ok(expires_at)
}

/// Withdraws `user`'s unexpired permission to re-link to `provider_id`, noting
/// who did it. Returns whether there was one.
///
/// # Errors
///
/// Database errors.
pub fn cancel_relink(
    conn: &Conn,
    provider_id: &str,
    user_id: i64,
    by: &str,
    now: i64,
) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM sso_relink_allowances
          WHERE provider_id = ?1 AND user_id = ?2 AND expires_at > ?3",
        params![provider_id, user_id, now],
    )?;
    if n == 0 {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, relink_cancelled_at, relink_cancelled_by)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             relink_cancelled_at = excluded.relink_cancelled_at,
             relink_cancelled_by = excluded.relink_cancelled_by",
        params![user_id, provider_id, now, by],
    )?;
    Ok(true)
}

/// A re-link a single sign-on found applicable but has not made yet: which
/// permission it uses, the identity it links and the verified address it matched.
/// Kept on a pending sign-in until the second step is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRelink {
    /// `sso_relink_allowances.id`.
    pub allowance_id: i64,
    /// Provider public id.
    pub provider_id: String,
    /// Issuer the identity was issued under.
    pub issuer: String,
    /// Client id.
    pub client_id: String,
    /// Subject.
    pub subject: String,
    /// The verified address (`email` claim, normalised) that matched the person.
    pub email: String,
}

impl PendingRelink {
    /// The identity to link.
    pub fn identity(&self) -> SsoIdentity<'_> {
        SsoIdentity {
            provider_id: &self.provider_id,
            issuer: &self.issuer,
            client_id: &self.client_id,
            subject: &self.subject,
        }
    }
}

/// Finds a permission to re-link that a single sign-on callback can use: its ID
/// token was fully validated, matched no link, and carried the `email` claim with
/// `email_verified` exactly `true` (`email`, normalised). Inside the caller's
/// transaction: the person with that address who holds an unexpired permission
/// for this provider, recorded under the issuer and client id of `id` (the
/// provider's current ones), and who may still re-link ([`relink_refused`];
/// administrators are let through here and checked by the caller as at every
/// single sign-on). Changes nothing: [`complete_relink`] uses the permission.
///
/// # Errors
///
/// Database errors.
pub fn find_relink(
    conn: &Conn,
    id: &SsoIdentity<'_>,
    email: &str,
    now: i64,
) -> Result<Option<(User, PendingRelink)>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, a.id FROM sso_relink_allowances a
                   JOIN users u ON u.id = a.user_id
                  WHERE u.email = ?1 AND a.provider_id = ?2 AND a.issuer = ?3
                    AND a.client_id = ?4 AND a.expires_at > ?5"
            ),
            params![email, id.provider_id, id.issuer, id.client_id, now],
            |r| Ok((user_from_row(r)?, r.get::<i64>(USER_COL_COUNT)?)),
        )
        .optional()?;
    let Some((row, allowance_id)) = row else {
        return Ok(None);
    };
    let user = build_user(row)?;
    if relink_refused(conn, &user, id.provider_id, true)?.is_some()
        || sso_identity_user(conn, id)?.is_some()
    {
        return Ok(None);
    }
    Ok(Some((
        user,
        PendingRelink {
            allowance_id,
            provider_id: id.provider_id.to_owned(),
            issuer: id.issuer.to_owned(),
            client_id: id.client_id.to_owned(),
            subject: id.subject.to_owned(),
            email: email.to_owned(),
        },
    )))
}

/// Whether `r` can still be made for the person `user_id` now, checking every
/// re-link rule again (inside the caller's transaction): single sign-on is on;
/// the provider still has the issuer and client id the permission and identity
/// were recorded under; the permission is unexpired and unchanged; the person
/// still has that address and may re-link ([`relink_refused`], administrators
/// only while "Allow Administrators" is on); and the identity is linked to
/// nobody. Returns the provider, or the reason class (`settings_changed`,
/// `administrator`, `relink_unavailable`).
///
/// # Errors
///
/// Database or JSON errors.
pub fn relink_usable(
    conn: &Conn,
    user_id: i64,
    r: &PendingRelink,
    now: i64,
) -> Result<std::result::Result<StoredProvider, &'static str>> {
    let settings = sign_in(conn)?;
    let provider = providers(conn)?
        .into_iter()
        .find(|p| p.public_id == r.provider_id);
    let Some(provider) = provider.filter(|p| {
        settings.as_ref().is_some_and(|s| s.sso_enabled)
            && p.issuer == r.issuer
            && p.client_id == r.client_id
    }) else {
        return Ok(Err("settings_changed"));
    };
    let allow_admins = settings.is_some_and(|s| s.sso_allow_administrators);
    let Some(user) = user_by_id(conn, user_id)?.filter(|u| u.email == r.email) else {
        return Ok(Err("relink_unavailable"));
    };
    let allowance: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_relink_allowances
                         WHERE id = ?1 AND user_id = ?2 AND provider_id = ?3 AND issuer = ?4
                           AND client_id = ?5 AND expires_at > ?6)",
        params![
            r.allowance_id,
            user.id,
            r.provider_id,
            r.issuer,
            r.client_id,
            now
        ],
        |row| row.get(0),
    )?;
    if !allowance || sso_identity_user(conn, &r.identity())?.is_some() {
        return Ok(Err("relink_unavailable"));
    }
    Ok(
        match relink_refused(conn, &user, &r.provider_id, allow_admins)? {
            None => Ok(provider),
            Some(RelinkRefused::Administrator) => Err("administrator"),
            Some(_) => Err("relink_unavailable"),
        },
    )
}

/// Makes the re-link `r` for the person `user_id` (inside the caller's
/// transaction, which opens the session): checks [`relink_usable`], deletes the
/// permission (compare and delete: exactly one row, so it is used once even when
/// two sign-ins race for it) and links the identity to the person. Returns the
/// provider, or why it was not made (then nothing changed).
///
/// # Errors
///
/// Database or JSON errors.
pub fn complete_relink(
    conn: &Conn,
    user_id: i64,
    r: &PendingRelink,
    now: i64,
) -> Result<std::result::Result<StoredProvider, &'static str>> {
    let provider = match relink_usable(conn, user_id, r, now)? {
        Ok(p) => p,
        Err(why) => return Ok(Err(why)),
    };
    let taken = conn.execute(
        "DELETE FROM sso_relink_allowances WHERE id = ?1 AND user_id = ?2 AND expires_at > ?3",
        params![r.allowance_id, user_id, now],
    )?;
    if taken != 1 {
        return Ok(Err("relink_unavailable"));
    }
    conn.execute(
        "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at,
                                     last_used_at, relinked)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, TRUE)",
        params![
            user_id,
            r.provider_id,
            r.issuer,
            r.client_id,
            r.subject,
            now
        ],
    )?;
    Ok(Ok(provider))
}

/// Removes one person's link to one provider: an administrator's "Remove
/// Link" (`by_person` false) or the person's own Unlink (`by_person` true).
/// `sso_link_history` keeps their last sign-in, when the link was removed and
/// by whom, so the person shows as not linked and can be allowed to re-link
/// (after an administrator's removal, also needed to link it again
/// themselves). Ends their sessions and pending sign-ins through that
/// provider. Returns `None` when they have no link to it (nothing changed),
/// otherwise how many sessions ended.
///
/// # Errors
///
/// Database errors.
pub fn remove_sso_link(
    conn: &Conn,
    provider_id: &str,
    user_id: i64,
    by_person: bool,
    now: i64,
) -> Result<Option<usize>> {
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, last_sign_in_at, unlinked_at,
                                       unlinked_by_person)
         SELECT user_id, provider_id, last_used_at, ?3::bigint, ?4::boolean FROM sso_identities
          WHERE provider_id = ?1 AND user_id = ?2
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             last_sign_in_at = COALESCE(excluded.last_sign_in_at, sso_link_history.last_sign_in_at),
             unlinked_at = excluded.unlinked_at,
             unlinked_by_person = excluded.unlinked_by_person,
             relink_cancelled_at = NULL,
             relink_cancelled_by = NULL",
        params![provider_id, user_id, now, by_person],
    )?;
    // The identity itself is remembered, so that "Create Automatically" does not
    // turn it into a new person (see `sso_identity_removed`).
    conn.execute(
        "INSERT INTO sso_removed_identities (user_id, provider_id, issuer, client_id, subject,
                                             removed_at)
         SELECT user_id, provider_id, issuer, client_id, subject, ?3::bigint FROM sso_identities
          WHERE provider_id = ?1 AND user_id = ?2
         ON CONFLICT (provider_id, issuer, client_id, subject) DO UPDATE SET
             user_id = excluded.user_id, removed_at = excluded.removed_at",
        params![provider_id, user_id, now],
    )?;
    let removed = conn.execute(
        "DELETE FROM sso_identities WHERE provider_id = ?1 AND user_id = ?2",
        params![provider_id, user_id],
    )?;
    if removed == 0 {
        return Ok(None);
    }
    take_group_administrators(conn, provider_id, Some(user_id))?;
    Ok(Some(delete_user_method_sessions(
        conn,
        user_id,
        &session_method_sso(provider_id),
    )?))
}

/// The people linked to a provider (name and email address), by name: who loses
/// their link when its issuer or client id changes or it is removed.
///
/// # Errors
///
/// Database errors.
pub fn sso_linked_people(conn: &Conn, provider_id: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT u.name, u.email FROM sso_identities i JOIN users u ON u.id = i.user_id
          WHERE i.provider_id = ?1 AND NOT u.provisional ORDER BY translate(u.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\", u.id",
    )?;
    let rows = stmt
        .query_map(params![provider_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The names of the people with an unexpired permission to re-link to a
/// provider, by name.
///
/// # Errors
///
/// Database errors.
pub fn sso_relink_names(conn: &Conn, provider_id: &str, now: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT u.name FROM sso_relink_allowances a JOIN users u ON u.id = a.user_id
          WHERE a.provider_id = ?1 AND a.expires_at > ?2 ORDER BY translate(u.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\", u.id",
    )?;
    let rows = stmt
        .query_map(params![provider_id, now], |r| r.get(0))?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Single sign-on invitations ("Add Person")
// ---------------------------------------------------------------------------

/// How long an invitation to sign in once through single sign-on lasts.
pub const SSO_INVITATION_SECONDS: i64 = 7 * 24 * 3600;

/// How long a claimed invitation (see [`finish_provisional`]) lasts after its own
/// expiry: an added person who claimed it just before then still has the time a
/// second step can take (setting it up, then saving recovery codes, each up to
/// [`crate::two_step::PENDING_SET_UP_SECONDS`]). After that the claim has ended
/// whatever pending sign-ins remain, so signing in again and again cannot keep
/// it alive.
pub const CLAIM_GRACE_SECONDS: i64 = 2 * crate::two_step::PENDING_SET_UP_SECONDS;

/// An unexpired invitation: a person an administrator added for a provider set
/// to "Only People An Administrator Has Added", who has not signed in yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoInvitation {
    /// Public id (for "Cancel").
    pub public_id: String,
    /// Provider public id.
    pub provider_id: String,
    /// Name the person gets.
    pub name: String,
    /// The address the provider must send, verified, in the `email` claim.
    pub email: String,
    /// Email address of the administrator who added them.
    pub created_by: String,
    /// When.
    pub created_at: i64,
    /// Until when it can be used.
    pub expires_at: i64,
}

const INVITATION_COLS: &str =
    "public_id, provider_id, name, email, created_by, created_at, expires_at";

fn invitation_from_row(r: &Row<'_>) -> wemailit_sql::Result<SsoInvitation> {
    Ok(SsoInvitation {
        public_id: r.get(0)?,
        provider_id: r.get(1)?,
        name: r.get(2)?,
        email: r.get(3)?,
        created_by: r.get(4)?,
        created_at: r.get(5)?,
        expires_at: r.get(6)?,
    })
}

/// Why an invitation was not recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationRefused {
    /// A person already has this address.
    EmailTaken,
    /// An unexpired invitation for this address exists on this provider.
    AlreadyAdded,
}

/// Deletes expired invitations. Returns how many.
///
/// # Errors
///
/// Database errors.
pub fn delete_expired_sso_invitations(conn: &Conn, now: i64) -> Result<usize> {
    // A claimed one stays while its provisional person can still finish, up to
    // its expiry plus `CLAIM_GRACE_SECONDS`.
    Ok(conn.execute(
        "DELETE FROM sso_invitations WHERE expires_at <= ?1
            AND (claimed_by IS NULL OR expires_at <= ?1::bigint - ?2::bigint)",
        params![now, CLAIM_GRACE_SECONDS],
    )?)
}

/// Deletes provisional people (see [`finish_provisional`]) with no live pending
/// sign-in (their sign-in was abandoned, cancelled, refused or ended) or no live
/// claim (the invitation is gone, or past its expiry plus
/// [`CLAIM_GRACE_SECONDS`]). Their link,
/// two-step set-up state and pending sign-ins go with them (cascade), and the
/// invitation they claimed is released, usable again until its own expiry.
/// Nobody who ever signed in is deleted here. Returns how many.
///
/// # Errors
///
/// Database errors.
pub fn delete_orphan_provisional_people(conn: &Conn, now: i64) -> Result<usize> {
    let orphans = "SELECT id FROM users u WHERE u.provisional
           AND (NOT EXISTS (SELECT 1 FROM pending_sign_ins p
                             WHERE p.user_id = u.id AND p.expires_at > ?1)
                OR NOT EXISTS (SELECT 1 FROM sso_invitations i
                                WHERE i.claimed_by = u.id AND i.expires_at > ?1::bigint - ?2::bigint))";
    conn.execute(
        &format!("UPDATE sso_invitations SET claimed_by = NULL WHERE claimed_by IN ({orphans})"),
        params![now, CLAIM_GRACE_SECONDS],
    )?;
    // `provisional` again on the deleted row itself: PostgreSQL re-checks only
    // the outer condition against a row another transaction changed meanwhile
    // (a sign-in that just made this person a person), not the `IN` list.
    Ok(conn.execute(
        &format!("DELETE FROM users WHERE provisional AND id IN ({orphans})"),
        params![now, CLAIM_GRACE_SECONDS],
    )?)
}

/// Makes a provisional person a person, inside the transaction that opens their
/// first session: clears the flag and deletes the invitation they claimed (and,
/// by trigger, every other invitation for the address). Returns `Ok(None)` for a
/// person who is not provisional (nothing changed), `Ok(Some(invitation))` when
/// they joined, and `Err(())` when their claim is gone (the invitation was
/// cancelled, withdrawn by a provider change, or is past its expiry plus
/// [`CLAIM_GRACE_SECONDS`]): then nothing changed and the sign-in must not
/// finish.
///
/// # Errors
///
/// Database errors.
pub fn finish_provisional(
    conn: &Conn,
    user_id: i64,
    now: i64,
) -> Result<std::result::Result<Option<SsoInvitation>, ()>> {
    let provisional: bool = conn
        .query_row(
            "SELECT provisional FROM users WHERE id = ?1",
            params![user_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if !provisional {
        return Ok(Ok(None));
    }
    let claimed = conn
        .query_row(
            &format!(
                "SELECT {INVITATION_COLS} FROM sso_invitations
                  WHERE claimed_by = ?1 AND expires_at > ?2::bigint - ?3::bigint"
            ),
            params![user_id, now, CLAIM_GRACE_SECONDS],
            invitation_from_row,
        )
        .optional()?;
    let Some(invitation) = claimed else {
        return Ok(Err(()));
    };
    conn.execute(
        "UPDATE users SET provisional = FALSE WHERE id = ?1",
        params![user_id],
    )?;
    conn.execute(
        "DELETE FROM sso_invitations WHERE claimed_by = ?1",
        params![user_id],
    )?;
    Ok(Ok(Some(invitation)))
}

/// Whether `user_id` holds a live claim of an invitation (a provisional person
/// whose invitation was not cancelled or withdrawn and is not past its expiry
/// plus [`CLAIM_GRACE_SECONDS`]).
///
/// # Errors
///
/// Database errors.
pub fn has_invitation_claim(conn: &Conn, user_id: i64, now: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_invitations
                         WHERE claimed_by = ?1 AND expires_at > ?2::bigint - ?3::bigint)",
        params![user_id, now, CLAIM_GRACE_SECONDS],
        |r| r.get(0),
    )?)
}

/// Deletes one provisional person (their sign-in cannot finish). Does nothing to
/// anyone who is not provisional. Returns whether one was deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_provisional_person(conn: &Conn, user_id: i64) -> Result<bool> {
    conn.execute(
        "UPDATE sso_invitations SET claimed_by = NULL WHERE claimed_by = ?1
            AND ?1 IN (SELECT id FROM users WHERE provisional)",
        params![user_id],
    )?;
    Ok(conn.execute(
        "DELETE FROM users WHERE id = ?1 AND provisional",
        params![user_id],
    )? == 1)
}

/// A provider's unexpired invitations, and its claimed ones whatever their
/// expiry (an added person is signing in with it; cancelling it stops them), by
/// name.
///
/// # Errors
///
/// Database errors.
pub fn sso_invitations(conn: &Conn, provider_id: &str, now: i64) -> Result<Vec<SsoInvitation>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {INVITATION_COLS} FROM sso_invitations
          WHERE provider_id = ?1 AND (expires_at > ?2 OR claimed_by IS NOT NULL)
          ORDER BY translate(name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\", id"
    ))?;
    let rows = stmt
        .query_map(params![provider_id, now], invitation_from_row)?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Records an invitation for `email` (normalised, ASCII, checked by the
/// caller) to sign in once through `provider` within [`SSO_INVITATION_SECONDS`],
/// under its current issuer and client id. Refused when a person has the address
/// or an unexpired invitation for it exists on this provider. Returns the
/// invitation.
///
/// # Errors
///
/// Database errors.
pub fn add_sso_invitation(
    conn: &Conn,
    provider: &StoredProvider,
    public_id: &str,
    email: &str,
    name: &str,
    by: &User,
    now: i64,
) -> Result<std::result::Result<SsoInvitation, InvitationRefused>> {
    // A provisional person holds the address only through their claim of an
    // invitation: that is "already added" on its provider, not "taken".
    let taken: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1 AND NOT provisional)",
        params![email],
        |r| r.get(0),
    )?;
    if taken {
        return Ok(Err(InvitationRefused::EmailTaken));
    }
    conn.execute(
        "DELETE FROM sso_invitations WHERE provider_id = ?1 AND email = ?2 AND expires_at <= ?3
            AND claimed_by IS NULL",
        params![provider.public_id, email, now],
    )?;
    let inserted = conn.execute(
        "INSERT INTO sso_invitations (public_id, provider_id, issuer, client_id, email, name,
                                      created_by, created_by_user_id, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (provider_id, email) DO NOTHING",
        params![
            public_id,
            provider.public_id,
            provider.issuer,
            provider.client_id,
            email,
            name,
            by.email,
            by.id,
            now,
            now + SSO_INVITATION_SECONDS
        ],
    )?;
    if inserted == 0 {
        return Ok(Err(InvitationRefused::AlreadyAdded));
    }
    Ok(Ok(SsoInvitation {
        public_id: public_id.to_owned(),
        provider_id: provider.public_id.clone(),
        name: name.to_owned(),
        email: email.to_owned(),
        created_by: by.email.clone(),
        created_at: now,
        expires_at: now + SSO_INVITATION_SECONDS,
    }))
}

/// Cancels a provider's unexpired invitation, or a claimed one whatever its
/// expiry (its provisional person and their pending sign-ins go too). Returns it,
/// or `None` when there is no such invitation on this provider (used, expired
/// and unclaimed, or cancelled).
///
/// # Errors
///
/// Database errors.
pub fn cancel_sso_invitation(
    conn: &Conn,
    provider_id: &str,
    public_id: &str,
    now: i64,
) -> Result<Option<SsoInvitation>> {
    let claimed_by: Option<i64> = conn
        .query_row(
            "SELECT claimed_by FROM sso_invitations
              WHERE provider_id = ?1 AND public_id = ?2
                AND (expires_at > ?3 OR claimed_by IS NOT NULL)",
            params![provider_id, public_id, now],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let cancelled = conn
        .query_row(
            &format!(
                "DELETE FROM sso_invitations
                  WHERE provider_id = ?1 AND public_id = ?2
                    AND (expires_at > ?3 OR claimed_by IS NOT NULL)
                 RETURNING {INVITATION_COLS}"
            ),
            params![provider_id, public_id, now],
            invitation_from_row,
        )
        .optional()?;
    // A sign-in waiting for its second step with this invitation cannot finish
    // now: its provisional person goes, with the pending sign-in.
    if let (Some(_), Some(user_id)) = (&cancelled, claimed_by) {
        delete_provisional_person(conn, user_id)?;
    }
    Ok(cancelled)
}

/// The invitation a single sign-on callback can use (inside the caller's
/// transaction): the unexpired, unclaimed invitation for `email` on the provider
/// of `id`, recorded under the issuer and client id of `id` (the provider's
/// current ones, read again by the caller in the same transaction). Changes
/// nothing; [`claim_sso_invitation`] claims it for the provisional person.
///
/// # Errors
///
/// Database errors.
pub fn find_sso_invitation(
    conn: &Conn,
    id: &SsoIdentity<'_>,
    email: &str,
    now: i64,
) -> Result<Option<SsoInvitation>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {INVITATION_COLS} FROM sso_invitations
                  WHERE provider_id = ?1 AND issuer = ?2 AND client_id = ?3 AND email = ?4
                    AND expires_at > ?5 AND claimed_by IS NULL"
            ),
            params![id.provider_id, id.issuer, id.client_id, email, now],
            invitation_from_row,
        )
        .optional()?)
}

/// Claims an unclaimed invitation for the provisional person `user_id`
/// (compare and set: exactly one sign-in claims it even when two race).
/// Returns whether it was claimed.
///
/// # Errors
///
/// Database errors.
pub fn claim_sso_invitation(conn: &Conn, public_id: &str, user_id: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE sso_invitations SET claimed_by = ?2 WHERE public_id = ?1 AND claimed_by IS NULL",
        params![public_id, user_id],
    )? == 1)
}

// ---------------------------------------------------------------------------
// Encrypted secrets
// ---------------------------------------------------------------------------

/// Stores a sealed secret under `name`.
///
/// # Errors
///
/// Database errors.
pub fn put_secret(conn: &Conn, name: &str, sealed: &Sealed, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO encrypted_secrets (name, key_id, algorithm, nonce, ciphertext, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (name) DO UPDATE SET key_id = excluded.key_id,
             algorithm = excluded.algorithm, nonce = excluded.nonce,
             ciphertext = excluded.ciphertext, updated_at = excluded.updated_at",
        params![
            name,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext,
            now
        ],
    )?;
    Ok(())
}

/// Loads a sealed secret.
///
/// # Errors
///
/// Database errors, or an unknown algorithm.
pub fn get_secret(conn: &Conn, name: &str) -> Result<Option<Sealed>> {
    let row = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext FROM encrypted_secrets WHERE name = ?1",
            params![name],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Vec<u8>>(2)?,
                    r.get::<Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(key_id, alg, nonce, ciphertext)| {
        anyhow::ensure!(
            alg == SECRET_ALGORITHM,
            "secret {name} uses unknown algorithm {alg}"
        );
        Ok(Sealed {
            key_id,
            nonce,
            ciphertext,
        })
    })
    .transpose()
}

/// Whether a secret is stored under `name`.
///
/// # Errors
///
/// Database errors.
pub fn secret_exists(conn: &Conn, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM encrypted_secrets WHERE name = ?1)",
        params![name],
        |r| r.get(0),
    )?)
}

/// Deletes a secret. Missing secrets are not an error.
///
/// # Errors
///
/// Database errors.
pub fn delete_secret(conn: &Conn, name: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM encrypted_secrets WHERE name = ?1",
        params![name],
    )?;
    Ok(())
}

/// Names and key ids of all stored secrets.
///
/// # Errors
///
/// Database errors.
pub fn secret_key_ids(conn: &Conn) -> Result<Vec<(String, String)>> {
    let mut stmt =
        conn.prepare("SELECT name, key_id FROM encrypted_secrets ORDER BY name COLLATE \"C\"")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Mail account secrets (see `crate::mail::MailSecrets`)
// ---------------------------------------------------------------------------

/// The row key of a mail account secret: the engine's owner id, account id and
/// secret kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSecretRow {
    /// Owner id (`user:<public id>`).
    pub owner: String,
    /// The engine's account id.
    pub account: i64,
    /// Secret kind (`imap-password`, `smtp-password`).
    pub kind: String,
}

/// Stores a sealed mail secret for `row`, if `row.owner` is an enabled user.
/// Returns `false` (and stores nothing) when no enabled user has that owner id.
///
/// # Errors
///
/// Database errors.
pub fn put_mail_secret(
    conn: &Conn,
    row: &MailSecretRow,
    sealed: &Sealed,
    stamp: &MailSecretStamp,
    now: i64,
) -> Result<bool> {
    let n = conn.execute(
        "INSERT INTO mail_secrets
             (owner, user_id, account, kind, key_id, algorithm, nonce, ciphertext, updated_at,
              verified_endpoint, version)
         SELECT ?1::text, u.id, ?2::bigint, ?3::text, ?4::text, ?5::text, ?6::bytea, ?7::bytea,
                ?8::bigint, ?9::text, ?10::bigint FROM users u
          WHERE 'user:' || u.public_id = ?1 AND NOT u.disabled
         ON CONFLICT (owner, account, kind) DO UPDATE SET
             user_id = excluded.user_id, key_id = excluded.key_id,
             algorithm = excluded.algorithm, nonce = excluded.nonce,
             ciphertext = excluded.ciphertext, updated_at = excluded.updated_at,
             verified_endpoint = excluded.verified_endpoint, version = excluded.version",
        params![
            row.owner,
            row.account,
            row.kind,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext,
            now,
            stamp.verified_endpoint,
            stamp.version
        ],
    )?;
    Ok(n == 1)
}

/// What a stored mail password is tagged with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSecretStamp {
    /// The `ServerEndpoint::fingerprint` of the Mail Server's IMAP server when it
    /// was stored (`None` without a Mail Server).
    pub verified_endpoint: Option<String>,
    /// A fresh random number, so a later compare-and-delete removes exactly this
    /// value and never a newer one.
    pub version: i64,
}

/// The version of each stored IMAP password of `owner`, by account.
///
/// # Errors
///
/// Database errors.
pub fn mail_secret_versions(conn: &Conn, owner: &str) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT account, version FROM mail_secrets WHERE owner = ?1 AND kind = 'imap-password'",
    )?;
    let rows = stmt
        .query_map(params![owner], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The background sync choice of person `user` (Settings → Mail), if they
/// made one; `None` for the default. A stored name this server does not know
/// (never written by it) reads as the default too.
///
/// # Errors
///
/// Database errors.
pub fn mail_sync_choice(
    conn: &Conn,
    user: i64,
) -> Result<Option<wemailit_core::background::SyncChoice>> {
    let name: Option<String> = conn
        .query_row(
            "SELECT choice FROM mail_sync_choices WHERE user_id = ?1",
            params![user],
            |r| r.get(0),
        )
        .optional()?;
    Ok(name.and_then(|n| wemailit_core::background::SyncChoice::parse(&n)))
}

/// Stores the background sync choice of person `user`.
///
/// # Errors
///
/// Database errors (also for a person who does not exist).
pub fn set_mail_sync_choice(
    conn: &Conn,
    user: i64,
    choice: wemailit_core::background::SyncChoice,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO mail_sync_choices (user_id, choice, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET choice = excluded.choice,
                                             updated_at = excluded.updated_at",
        params![user, choice.as_str(), now],
    )?;
    Ok(())
}

/// Deletes both mail passwords of one account of `owner`, but only if its
/// IMAP password still has `version`. Returns how many were deleted. The
/// account's other secrets (its calendar feed key) stay: a password that
/// stopped working says nothing of them.
///
/// # Errors
///
/// Database errors.
pub fn delete_mail_account_secrets_if_version(
    conn: &Conn,
    owner: &str,
    account: i64,
    version: i64,
) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE owner = ?1 AND account = ?2
           AND kind IN ('imap-password', 'smtp-password')
           AND EXISTS (SELECT 1 FROM mail_secrets WHERE owner = ?1 AND account = ?2
                         AND kind = 'imap-password' AND version = ?3)",
        params![owner, account, version],
    )?)
}

/// When the IMAP password of one account of `owner` was stored, if it is.
///
/// # Errors
///
/// Database errors.
pub fn mail_secret_updated_at(conn: &Conn, owner: &str, account: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT updated_at FROM mail_secrets
              WHERE owner = ?1 AND account = ?2 AND kind = 'imap-password'",
            params![owner, account],
            |r| r.get(0),
        )
        .optional()?)
}

/// Deletes every mail secret checked against the Mail Server `endpoint` (a
/// fingerprint), and those with no record of it. Returns how many were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_mail_secrets_verified_at(conn: &Conn, endpoint: &str) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE verified_endpoint IS NULL OR verified_endpoint = ?1",
        params![endpoint],
    )?)
}

/// The version of the mail secret stored for `row`.
///
/// # Errors
///
/// Database errors.
pub fn mail_secret_version(conn: &Conn, row: &MailSecretRow) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT version FROM mail_secrets WHERE owner = ?1 AND account = ?2 AND kind = ?3",
            params![row.owner, row.account, row.kind],
            |r| r.get(0),
        )
        .optional()?)
}

/// Loads the sealed mail secret of `row`.
///
/// # Errors
///
/// Database errors, or an unknown algorithm.
pub fn get_mail_secret(conn: &Conn, row: &MailSecretRow) -> Result<Option<Sealed>> {
    let found = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext FROM mail_secrets
              WHERE owner = ?1 AND account = ?2 AND kind = ?3",
            params![row.owner, row.account, row.kind],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Vec<u8>>(2)?,
                    r.get::<Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    found
        .map(|(key_id, alg, nonce, ciphertext)| {
            anyhow::ensure!(
                alg == SECRET_ALGORITHM,
                "a mail secret uses unknown algorithm {alg}"
            );
            Ok(Sealed {
                key_id,
                nonce,
                ciphertext,
            })
        })
        .transpose()
}

/// Deletes the mail secret of `row`. Missing secrets are not an error.
///
/// # Errors
///
/// Database errors.
pub fn delete_mail_secret(conn: &Conn, row: &MailSecretRow) -> Result<()> {
    conn.execute(
        "DELETE FROM mail_secrets WHERE owner = ?1 AND account = ?2 AND kind = ?3",
        params![row.owner, row.account, row.kind],
    )?;
    Ok(())
}

/// Deletes every mail secret of one account of `owner` in one statement (and so
/// atomically). Returns how many were deleted.
///
/// # Errors
///
/// Database errors.
pub fn delete_mail_account_secrets(conn: &Conn, owner: &str, account: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE owner = ?1 AND account = ?2",
        params![owner, account],
    )?)
}

/// Every mail secret row with its key id.
///
/// # Errors
///
/// Database errors.
pub fn mail_secret_key_ids(conn: &Conn) -> Result<Vec<(MailSecretRow, String)>> {
    let mut stmt = conn.prepare(
        "SELECT owner, account, kind, key_id FROM mail_secrets
          ORDER BY owner COLLATE \"C\", account, kind COLLATE \"C\"",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                MailSecretRow {
                    owner: r.get(0)?,
                    account: r.get(1)?,
                    kind: r.get(2)?,
                },
                r.get(3)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Replaces the sealed value of an existing mail secret row (key rotation).
///
/// # Errors
///
/// Database errors.
pub fn reseal_mail_secret(
    conn: &Conn,
    row: &MailSecretRow,
    sealed: &Sealed,
    now: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE mail_secrets SET key_id = ?4, algorithm = ?5, nonce = ?6, ciphertext = ?7,
                updated_at = ?8
          WHERE owner = ?1 AND account = ?2 AND kind = ?3",
        params![
            row.owner,
            row.account,
            row.kind,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext,
            now
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Two-step verification
// ---------------------------------------------------------------------------

/// The stage of a pending sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingStage {
    /// Enter a code (or a recovery code).
    Code,
    /// Two-step verification must be set up before the session opens.
    SetUp,
    /// Recovery codes were shown; they must be saved before the session opens.
    Codes,
}

impl PendingStage {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::SetUp => "set_up",
            Self::Codes => "codes",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "code" => Ok(Self::Code),
            "set_up" => Ok(Self::SetUp),
            "codes" => Ok(Self::Codes),
            other => Err(anyhow!("unknown pending stage {other:?} in database")),
        }
    }
}

/// Why two-step verification must be set up before a session opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequiredFor {
    /// The policy requires it for administrators.
    Administrators,
    /// The policy requires it for everyone.
    Everyone,
    /// It was asked for this person (the first administrator's choice in setup).
    You,
}

impl RequiredFor {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Administrators => "administrators",
            Self::Everyone => "everyone",
            Self::You => "you",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "administrators" => Ok(Self::Administrators),
            "everyone" => Ok(Self::Everyone),
            "you" => Ok(Self::You),
            other => Err(anyhow!("unknown reason {other:?} in database")),
        }
    }
}

/// Why recovery codes are shown at the end of a pending sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CodesReason {
    /// Two-step verification was just set up.
    SetUp,
    /// The last recovery code was used to sign in.
    NoneLeft,
}

impl CodesReason {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetUp => "set_up",
            Self::NoneLeft => "none_left",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "set_up" => Ok(Self::SetUp),
            "none_left" => Ok(Self::NoneLeft),
            other => Err(anyhow!("unknown codes reason {other:?} in database")),
        }
    }
}

/// A pending sign-in: the first step (password) was accepted, the second is
/// outstanding. It is not a session and opens nothing but the two-step routes.
#[derive(Debug, Clone)]
pub struct PendingSignIn {
    /// The person.
    pub user: User,
    /// `standard`, or `recovery` for the administrator recovery sign-in.
    pub kind: SessionKind,
    /// The sign-in method of the first step (see [`SESSION_METHOD_LOCAL`]).
    pub method: String,
    /// For Mailbox Login: the IMAP server that checked the password.
    pub verified_endpoint: Option<String>,
    /// Stage.
    pub stage: PendingStage,
    /// The second step done so far (set when a code or recovery code was
    /// accepted but the session waits for the recovery codes to be saved).
    pub second_step: SecondStep,
    /// Why set-up is required (stage `set_up`).
    pub required_for: Option<RequiredFor>,
    /// Why recovery codes are shown (stage `codes`).
    pub codes_reason: Option<CodesReason>,
    /// Client address at the first step.
    pub client_ip: Option<String>,
    /// Browser label.
    pub label: String,
    /// Expiry.
    pub expires_at: i64,
    /// A single sign-on re-link made only when the sign-in completes.
    pub relink: Option<PendingRelink>,
    /// The first step (see [`passkeys::first_step`]).
    pub first_step: String,
    /// The key that was the first or the second step so far.
    pub passkey_id: Option<i64>,
}

/// A new pending sign-in.
#[derive(Debug)]
pub struct NewPendingSignIn<'a> {
    /// Token hash.
    pub token_hash: &'a [u8],
    /// The person.
    pub user_id: i64,
    /// Kind.
    pub kind: SessionKind,
    /// Method of the first step.
    pub method: &'a str,
    /// For Mailbox Login: the IMAP server that checked the password.
    pub verified_endpoint: Option<&'a str>,
    /// Stage.
    pub stage: PendingStage,
    /// Why set-up is required.
    pub required_for: Option<RequiredFor>,
    /// Client address.
    pub client_ip: Option<&'a str>,
    /// Browser label.
    pub label: &'a str,
    /// Expiry.
    pub expires_at: i64,
    /// A single sign-on re-link to make when the sign-in completes.
    pub relink: Option<&'a PendingRelink>,
    /// The first step (see [`passkeys::first_step`]).
    pub first_step: &'a str,
    /// The second step already done (a passkey sign-in waiting for its
    /// recovery codes to be saved), else `none`.
    pub second_step: SecondStep,
    /// The key that was the first step.
    pub passkey_id: Option<i64>,
}

/// Maximum pending sign-ins per person; the oldest are removed beyond this.
pub const MAX_PENDING_PER_USER: i64 = 10;

/// Stores a pending sign-in, drops expired ones and keeps at most
/// [`MAX_PENDING_PER_USER`] per person.
///
/// # Errors
///
/// Database errors.
pub fn insert_pending_sign_in(conn: &Conn, p: &NewPendingSignIn<'_>, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "INSERT INTO pending_sign_ins (token_hash, user_id, kind, method, verified_endpoint, stage,
                                       required_for, client_ip, label, created_at, expires_at,
                                       relink_allowance_id, relink_provider_id, relink_issuer,
                                       relink_client_id, relink_subject, relink_email,
                                       first_step, second_step, passkey_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20)",
        params![
            p.token_hash,
            p.user_id,
            p.kind.as_str(),
            p.method,
            p.verified_endpoint,
            p.stage.as_str(),
            p.required_for.map(RequiredFor::as_str),
            p.client_ip,
            p.label,
            now,
            p.expires_at,
            p.relink.map(|r| r.allowance_id),
            p.relink.map(|r| r.provider_id.as_str()),
            p.relink.map(|r| r.issuer.as_str()),
            p.relink.map(|r| r.client_id.as_str()),
            p.relink.map(|r| r.subject.as_str()),
            p.relink.map(|r| r.email.as_str()),
            p.first_step,
            p.second_step.as_str(),
            p.passkey_id,
        ],
    )?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1 AND token_hash NOT IN (
             SELECT token_hash FROM pending_sign_ins WHERE user_id = ?1
             ORDER BY created_at DESC, seq DESC LIMIT ?2)",
        params![p.user_id, MAX_PENDING_PER_USER],
    )?;
    Ok(())
}

/// A pending sign-in by token hash if it has not expired and its person is not
/// disabled.
///
/// # Errors
///
/// Database errors.
pub fn live_pending_sign_in(conn: &Conn, hash: &[u8], now: i64) -> Result<Option<PendingSignIn>> {
    let n = USER_COL_COUNT;
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, p.kind, p.method, p.verified_endpoint, p.stage, p.second_step,
                        p.required_for, p.codes_reason, p.client_ip, p.label, p.expires_at,
                        p.relink_allowance_id, p.relink_provider_id, p.relink_issuer,
                        p.relink_client_id, p.relink_subject, p.relink_email,
                        p.first_step, p.passkey_id
                 FROM pending_sign_ins p JOIN users u ON u.id = p.user_id
                 WHERE p.token_hash = ?1 AND p.expires_at > ?2 AND NOT u.disabled"
            ),
            params![hash, now],
            |r| {
                let relink = match (
                    r.get::<Option<i64>>(n + 10)?,
                    r.get::<Option<String>>(n + 11)?,
                    r.get::<Option<String>>(n + 12)?,
                    r.get::<Option<String>>(n + 13)?,
                    r.get::<Option<String>>(n + 14)?,
                    r.get::<Option<String>>(n + 15)?,
                ) {
                    (
                        Some(allowance_id),
                        Some(provider_id),
                        Some(issuer),
                        Some(client_id),
                        Some(subject),
                        Some(email),
                    ) => Some(PendingRelink {
                        allowance_id,
                        provider_id,
                        issuer,
                        client_id,
                        subject,
                        email,
                    }),
                    _ => None,
                };
                Ok((
                    user_from_row(r)?,
                    [
                        r.get::<String>(n)?,
                        r.get::<String>(n + 1)?,
                        r.get::<String>(n + 3)?,
                        r.get::<String>(n + 4)?,
                        r.get::<String>(n + 8)?,
                    ],
                    [
                        r.get::<Option<String>>(n + 2)?,
                        r.get::<Option<String>>(n + 5)?,
                        r.get::<Option<String>>(n + 6)?,
                        r.get::<Option<String>>(n + 7)?,
                    ],
                    r.get::<i64>(n + 9)?,
                    relink,
                    (r.get::<String>(n + 16)?, r.get::<Option<i64>>(n + 17)?),
                ))
            },
        )
        .optional()?;
    let Some((
        u,
        [kind, method, stage, second, label],
        [verified, required, reason, ip],
        expires_at,
        relink,
        (first_step, passkey_id),
    )) = row
    else {
        return Ok(None);
    };
    Ok(Some(PendingSignIn {
        user: build_user(u)?,
        kind: SessionKind::parse(&kind)?,
        method,
        verified_endpoint: verified,
        stage: PendingStage::parse(&stage)?,
        second_step: SecondStep::parse(&second)?,
        required_for: required.as_deref().map(RequiredFor::parse).transpose()?,
        codes_reason: reason.as_deref().map(CodesReason::parse).transpose()?,
        client_ip: ip,
        label,
        expires_at,
        relink,
        first_step,
        passkey_id,
    }))
}

/// Records the key that was the second step of a pending sign-in that still
/// has to show recovery codes (inside the transaction that advanced it).
///
/// # Errors
///
/// Database errors.
pub fn set_pending_passkey(conn: &Conn, hash: &[u8], passkey_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE pending_sign_ins SET passkey_id = ?2 WHERE token_hash = ?1",
        params![hash, passkey_id],
    )?;
    Ok(())
}

/// Moves a pending sign-in from stage `from` to `to` (compare-and-set). Returns
/// `false` if it was not at `from` (another request moved it first) or is gone.
///
/// # Errors
///
/// Database errors.
pub fn advance_pending_sign_in(
    conn: &Conn,
    hash: &[u8],
    from: PendingStage,
    to: PendingStage,
    second_step: SecondStep,
    codes_reason: Option<CodesReason>,
    expires_at: i64,
) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE pending_sign_ins
            SET stage = ?3, second_step = ?4, codes_reason = ?5, expires_at = ?6
          WHERE token_hash = ?1 AND stage = ?2",
        params![
            hash,
            from.as_str(),
            to.as_str(),
            second_step.as_str(),
            codes_reason.map(CodesReason::as_str),
            expires_at
        ],
    )? == 1)
}

/// Deletes a pending sign-in. Returns whether it existed; exactly one request can
/// turn a pending sign-in into a session.
///
/// # Errors
///
/// Database errors.
pub fn delete_pending_sign_in(conn: &Conn, hash: &[u8]) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM pending_sign_ins WHERE token_hash = ?1",
        params![hash],
    )? == 1)
}

/// A confirmed authenticator secret (sealed) and its replay guard.
#[derive(Debug, Clone)]
pub struct TwoStepCredential {
    /// The sealed secret.
    pub sealed: Sealed,
    /// The time step of the last accepted code; only later steps are accepted.
    pub last_step: i64,
    /// When two-step verification was turned on (or the app replaced).
    pub created_at: i64,
    /// When a code was last accepted.
    pub last_used_at: Option<i64>,
}

fn sealed_from(key_id: String, alg: &str, nonce: Vec<u8>, ciphertext: Vec<u8>) -> Result<Sealed> {
    anyhow::ensure!(
        alg == SECRET_ALGORITHM,
        "a two-step secret uses unknown algorithm {alg}"
    );
    Ok(Sealed {
        key_id,
        nonce,
        ciphertext,
    })
}

/// Whether two-step verification is on for a person (the stored fact, or an
/// authenticator app; D9).
///
/// # Errors
///
/// Database errors.
pub fn two_step_on(conn: &Conn, user_id: i64) -> Result<bool> {
    Ok(user_by_id(conn, user_id)?.is_some_and(|u| u.two_step_enabled))
}

/// The confirmed authenticator secret of a person, if two-step verification is on.
///
/// # Errors
///
/// Database errors, or an unknown algorithm.
pub fn two_step_credential(conn: &Conn, user_id: i64) -> Result<Option<TwoStepCredential>> {
    let row = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext, last_step, created_at, last_used_at
               FROM two_step_credentials WHERE user_id = ?1",
            params![user_id],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Vec<u8>>(2)?,
                    r.get::<Vec<u8>>(3)?,
                    r.get::<i64>(4)?,
                    r.get::<i64>(5)?,
                    r.get::<Option<i64>>(6)?,
                ))
            },
        )
        .optional()?;
    row.map(
        |(key_id, alg, nonce, ct, last_step, created_at, last_used_at)| {
            Ok(TwoStepCredential {
                sealed: sealed_from(key_id, &alg, nonce, ct)?,
                last_step,
                created_at,
                last_used_at,
            })
        },
    )
    .transpose()
}

/// Stores (or replaces) the confirmed authenticator secret of a person, with the
/// time step of the code that confirmed it as the replay guard.
///
/// # Errors
///
/// Database errors.
pub fn put_two_step_credential(
    conn: &Conn,
    user_id: i64,
    sealed: &Sealed,
    last_step: i64,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO two_step_credentials
             (user_id, key_id, algorithm, nonce, ciphertext, last_step, created_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT (user_id) DO UPDATE SET key_id = excluded.key_id,
             algorithm = excluded.algorithm, nonce = excluded.nonce,
             ciphertext = excluded.ciphertext, last_step = excluded.last_step,
             created_at = excluded.created_at, last_used_at = excluded.last_used_at",
        params![
            user_id,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext,
            last_step,
            now
        ],
    )?;
    conn.execute(
        "UPDATE users SET two_step_on = TRUE, two_step_setup_required = FALSE,
                          two_step_reset_at = NULL, two_step_reset_by = NULL, updated_at = ?2
          WHERE id = ?1",
        params![user_id, now],
    )?;
    Ok(())
}

/// Records an accepted code at time step `step`, only if `step` is later than the
/// last accepted one (compare-and-set). Returns `false` for a replay, including a
/// code accepted by a concurrent request a moment ago.
///
/// # Errors
///
/// Database errors.
pub fn accept_two_step_step(conn: &Conn, user_id: i64, step: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE two_step_credentials SET last_step = ?2, last_used_at = ?3
          WHERE user_id = ?1 AND last_step < ?2",
        params![user_id, step, now],
    )? == 1)
}

/// Turns two-step verification off for a person: deletes the authenticator
/// secret, an unconfirmed one, the recovery codes and the trusted browsers,
/// and clears the stored "on" fact (D9). Keys are the caller's business
/// (Turn Off and Reset treat them differently, D20, D32). Returns whether it
/// was on.
///
/// # Errors
///
/// Database errors.
pub fn delete_two_step(conn: &Conn, user_id: i64) -> Result<bool> {
    let app = conn.execute(
        "DELETE FROM two_step_credentials WHERE user_id = ?1",
        params![user_id],
    )?;
    let fact = conn.execute(
        "UPDATE users SET two_step_on = FALSE WHERE id = ?1 AND two_step_on",
        params![user_id],
    )?;
    let n = usize::from(app == 1 || fact == 1);
    conn.execute(
        "DELETE FROM two_step_pending_secrets WHERE user_id = ?1",
        params![user_id],
    )?;
    conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
    )?;
    conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(n == 1)
}

/// Stores the unconfirmed authenticator secret of a person (replacing an earlier
/// one), owned by the pending sign-in or session whose token hash is
/// `owner_hash`.
///
/// # Errors
///
/// Database errors.
pub fn put_pending_two_step_secret(
    conn: &Conn,
    user_id: i64,
    owner_hash: &[u8],
    sealed: &Sealed,
    now: i64,
    expires_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO two_step_pending_secrets
             (user_id, owner_hash, key_id, algorithm, nonce, ciphertext, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (user_id) DO UPDATE SET owner_hash = excluded.owner_hash,
             key_id = excluded.key_id, algorithm = excluded.algorithm, nonce = excluded.nonce,
             ciphertext = excluded.ciphertext, created_at = excluded.created_at,
             expires_at = excluded.expires_at",
        params![
            user_id,
            owner_hash,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext,
            now,
            expires_at
        ],
    )?;
    Ok(())
}

/// The unconfirmed authenticator secret of a person, if it belongs to
/// `owner_hash` and has not expired.
///
/// # Errors
///
/// Database errors, or an unknown algorithm.
pub fn pending_two_step_secret(
    conn: &Conn,
    user_id: i64,
    owner_hash: &[u8],
    now: i64,
) -> Result<Option<Sealed>> {
    let row = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext FROM two_step_pending_secrets
              WHERE user_id = ?1 AND owner_hash = ?2 AND expires_at > ?3",
            params![user_id, owner_hash, now],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Vec<u8>>(2)?,
                    r.get::<Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(k, a, n, c)| sealed_from(k, &a, n, c)).transpose()
}

/// Deletes the unconfirmed authenticator secret of a person.
///
/// # Errors
///
/// Database errors.
pub fn delete_pending_two_step_secret(conn: &Conn, user_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM two_step_pending_secrets WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(())
}

/// Replaces all recovery codes of a person by these hashes.
///
/// # Errors
///
/// Database errors.
pub fn replace_recovery_codes(
    conn: &Conn,
    user_id: i64,
    hashes: &[[u8; 32]],
    now: i64,
) -> Result<()> {
    conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
    )?;
    for h in hashes {
        conn.execute(
            "INSERT INTO recovery_codes (user_id, code_hash, created_at) VALUES (?1, ?2, ?3)",
            params![user_id, h.as_slice(), now],
        )?;
    }
    Ok(())
}

/// Uses up a recovery code: deletes it in one statement, so of two concurrent
/// requests with the same code exactly one succeeds. Returns whether it existed.
///
/// # Errors
///
/// Database errors.
pub fn consume_recovery_code(conn: &Conn, user_id: i64, hash: &[u8; 32]) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1 AND code_hash = ?2",
        params![user_id, hash.as_slice()],
    )? == 1)
}

/// How many unused recovery codes a person has.
///
/// # Errors
///
/// Database errors.
pub fn recovery_codes_left(conn: &Conn, user_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
        |r| r.get(0),
    )?)
}

/// Maximum trusted browsers per person; the oldest are forgotten beyond this.
pub const MAX_TRUSTED_BROWSERS_PER_USER: i64 = 10;

/// A new trusted browser.
#[derive(Debug)]
pub struct NewTrustedBrowser<'a> {
    /// SHA-256 of the cookie token.
    pub token_hash: &'a [u8],
    /// Opaque id.
    pub public_id: &'a str,
    /// The person.
    pub user_id: i64,
    /// Browser label.
    pub label: &'a str,
    /// Client address.
    pub client_ip: Option<&'a str>,
    /// Absolute expiry.
    pub expires_at: i64,
}

/// Stores a trusted browser and keeps at most [`MAX_TRUSTED_BROWSERS_PER_USER`]
/// per person.
///
/// # Errors
///
/// Database errors.
pub fn insert_trusted_browser(conn: &Conn, t: &NewTrustedBrowser<'_>, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM trusted_browsers WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "INSERT INTO trusted_browsers (token_hash, public_id, user_id, label, client_ip,
                                       created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            t.token_hash,
            t.public_id,
            t.user_id,
            t.label,
            t.client_ip,
            now,
            t.expires_at
        ],
    )?;
    conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1 AND token_hash NOT IN (
             SELECT token_hash FROM trusted_browsers WHERE user_id = ?1
             ORDER BY created_at DESC, seq DESC LIMIT ?2)",
        params![t.user_id, MAX_TRUSTED_BROWSERS_PER_USER],
    )?;
    Ok(())
}

/// Whether `hash` is a live trusted browser of `user_id`; records its use if so.
///
/// # Errors
///
/// Database errors.
pub fn use_trusted_browser(conn: &Conn, hash: &[u8], user_id: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE trusted_browsers SET last_used_at = ?3
          WHERE token_hash = ?1 AND user_id = ?2 AND expires_at > ?3",
        params![hash, user_id, now],
    )? == 1)
}

/// A trusted browser as listed for its person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedBrowserRow {
    /// Opaque id.
    pub public_id: String,
    /// SHA-256 of the cookie token (marks "this browser"; never sent).
    pub token_hash: Vec<u8>,
    /// Browser label.
    pub label: String,
    /// When it was trusted.
    pub created_at: i64,
    /// When the trust ends.
    pub expires_at: i64,
    /// When it last skipped the code.
    pub last_used_at: Option<i64>,
}

/// The live trusted browsers of a person, newest first.
///
/// # Errors
///
/// Database errors.
pub fn user_trusted_browsers(
    conn: &Conn,
    user_id: i64,
    now: i64,
) -> Result<Vec<TrustedBrowserRow>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, token_hash, label, created_at, expires_at, last_used_at
           FROM trusted_browsers WHERE user_id = ?1 AND expires_at > ?2
          ORDER BY created_at DESC, seq DESC",
    )?;
    let rows = stmt
        .query_map(params![user_id, now], |r| {
            Ok(TrustedBrowserRow {
                public_id: r.get(0)?,
                token_hash: r.get(1)?,
                label: r.get(2)?,
                created_at: r.get(3)?,
                expires_at: r.get(4)?,
                last_used_at: r.get(5)?,
            })
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Forgets one trusted browser of a person. Returns whether it existed.
///
/// # Errors
///
/// Database errors.
pub fn delete_trusted_browser(conn: &Conn, user_id: i64, public_id: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1 AND public_id = ?2",
        params![user_id, public_id],
    )? == 1)
}

/// Forgets every trusted browser of a person. Returns how many.
///
/// # Errors
///
/// Database errors.
pub fn delete_user_trusted_browsers(conn: &Conn, user_id: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1",
        params![user_id],
    )?)
}

/// Forgets every trusted browser of everyone. Returns how many.
///
/// # Errors
///
/// Database errors.
pub fn delete_all_trusted_browsers(conn: &Conn) -> Result<usize> {
    Ok(conn.execute("DELETE FROM trusted_browsers", [])?)
}

/// The administrator's two-step verification settings (the policy itself is part
/// of the Local Accounts settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoStepSettings {
    /// Ask for the code after Mailbox Login when the policy covers the person.
    pub ask_after_mailbox_login: bool,
    /// Offer "Trust This Browser For 30 Days", and honour trusted browsers.
    pub allow_trusted_browsers: bool,
}

/// The two-step verification settings.
///
/// # Errors
///
/// Database errors.
pub fn two_step_settings(conn: &Conn) -> Result<TwoStepSettings> {
    Ok(conn.query_row(
        "SELECT ask_after_mailbox_login, allow_trusted_browsers
           FROM two_step_settings WHERE id = 1",
        [],
        |r| {
            Ok(TwoStepSettings {
                ask_after_mailbox_login: r.get(0)?,
                allow_trusted_browsers: r.get(1)?,
            })
        },
    )?)
}

/// Whether the update of version 13 made two-step verification optional here,
/// and no administrator has saved the rule since.
///
/// # Errors
///
/// Database errors.
pub fn two_step_made_optional(conn: &Conn) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT made_optional_at IS NOT NULL FROM two_step_settings WHERE id = 1",
        [],
        |r| r.get(0),
    )?)
}

/// An administrator chose the two-step rule: the notice that the update made
/// two-step verification optional goes.
///
/// # Errors
///
/// Database errors.
pub fn answer_made_optional(conn: &Conn) -> Result<()> {
    conn.execute(
        "UPDATE two_step_settings SET made_optional_at = NULL WHERE id = 1",
        [],
    )?;
    Ok(())
}

/// Saves the two-step verification settings; the notice that the update made
/// two-step verification optional is answered with it.
///
/// # Errors
///
/// Database errors.
pub fn put_two_step_settings(conn: &Conn, s: &TwoStepSettings, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE two_step_settings SET ask_after_mailbox_login = ?1,
                allow_trusted_browsers = ?2, updated_at = ?3, made_optional_at = NULL
          WHERE id = 1",
        params![s.ask_after_mailbox_login, s.allow_trusted_browsers, now],
    )?;
    Ok(())
}

/// Records that an administrator (or the server command) reset a person's
/// two-step verification.
///
/// # Errors
///
/// Database errors.
pub fn set_two_step_reset(conn: &Conn, user_id: i64, by: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE users SET two_step_reset_at = ?2, two_step_reset_by = ?3, updated_at = ?2
          WHERE id = ?1",
        params![user_id, now, by],
    )?;
    Ok(())
}

/// One person as listed on the administrator's two-step page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwoStepPersonRow {
    /// The person.
    pub user: User,
    /// Has a WeMailIt password.
    pub has_password: bool,
    /// `users.origin` ([`ORIGIN_MAILBOX_LOGIN`] for people created by Mailbox Login).
    pub origin: Option<String>,
    /// When two-step verification was turned on.
    pub enabled_at: Option<i64>,
    /// When it was last reset by an administrator, and by whom.
    pub reset: Option<(i64, String)>,
}

/// Everyone (not disabled), administrators first, then by name.
///
/// # Errors
///
/// Database errors.
pub fn two_step_people(conn: &Conn) -> Result<Vec<TwoStepPersonRow>> {
    let n = USER_COL_COUNT;
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS}, EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id),
                u.origin, (SELECT created_at FROM two_step_credentials t WHERE t.user_id = u.id),
                u.two_step_reset_at, u.two_step_reset_by
           FROM users u WHERE NOT u.disabled AND NOT u.provisional
          ORDER BY u.role = 'administrator' DESC, translate(u.name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') COLLATE \"C\", u.id"
    ))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                user_from_row(r)?,
                r.get::<bool>(n)?,
                r.get::<Option<String>>(n + 1)?,
                r.get::<Option<i64>>(n + 2)?,
                r.get::<Option<i64>>(n + 3)?,
                r.get::<Option<String>>(n + 4)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(
            |(u, has_password, origin, enabled_at, reset_at, reset_by)| {
                Ok(TwoStepPersonRow {
                    user: build_user(u)?,
                    has_password,
                    origin,
                    enabled_at,
                    reset: reset_at.map(|at| (at, reset_by.unwrap_or_default())),
                })
            },
        )
        .collect()
}

/// A person by public id, for administrators acting on them. A provisional
/// person (an added person whose first sign-in waits for its second step) is not
/// a person yet: `None`, so nobody can allow it to re-link, remove its link or
/// reset its two-step verification.
///
/// # Errors
///
/// Database errors.
pub fn user_by_public_id(conn: &Conn, public_id: &str) -> Result<Option<User>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS} FROM users u WHERE u.public_id = ?1 AND NOT u.provisional"
            ),
            params![public_id],
            user_from_row,
        )
        .optional()?;
    row.map(build_user).transpose()
}

/// Whether a person has a WeMailIt password, when it was last changed, and their
/// `users.origin`.
///
/// # Errors
///
/// Database errors.
pub fn password_facts(conn: &Conn, user_id: i64) -> Result<(Option<i64>, Option<String>)> {
    Ok(conn.query_row(
        "SELECT (SELECT changed_at FROM password_credentials p WHERE p.user_id = u.id), u.origin
           FROM users u WHERE u.id = ?1",
        params![user_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Which sealed authenticator secret a row holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoStepSecretKind {
    /// Confirmed (`two_step_credentials`).
    Confirmed,
    /// Not confirmed yet (`two_step_pending_secrets`).
    Unconfirmed,
}

/// Every sealed authenticator secret: the person's internal and public id, which
/// table, and the key id.
///
/// # Errors
///
/// Database errors.
pub fn two_step_secret_key_ids(
    conn: &Conn,
) -> Result<Vec<(i64, String, TwoStepSecretKind, String)>> {
    let mut out = Vec::new();
    for (table, kind) in [
        ("two_step_credentials", TwoStepSecretKind::Confirmed),
        ("two_step_pending_secrets", TwoStepSecretKind::Unconfirmed),
    ] {
        let mut stmt = conn.prepare(&format!(
            "SELECT t.user_id, u.public_id, t.key_id FROM {table} t JOIN users u ON u.id = t.user_id
              ORDER BY t.user_id"
        ))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, kind, r.get(2)?)))?
            .collect::<wemailit_sql::Result<Vec<_>>>()?;
        out.extend(rows);
    }
    Ok(out)
}

/// The sealed authenticator secret of one row (see [`two_step_secret_key_ids`]).
///
/// # Errors
///
/// Database errors, or an unknown algorithm.
pub fn two_step_sealed(
    conn: &Conn,
    user_id: i64,
    kind: TwoStepSecretKind,
) -> Result<Option<Sealed>> {
    let table = match kind {
        TwoStepSecretKind::Confirmed => "two_step_credentials",
        TwoStepSecretKind::Unconfirmed => "two_step_pending_secrets",
    };
    let row = conn
        .query_row(
            &format!("SELECT key_id, algorithm, nonce, ciphertext FROM {table} WHERE user_id = ?1"),
            params![user_id],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Vec<u8>>(2)?,
                    r.get::<Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(k, a, n, c)| sealed_from(k, &a, n, c)).transpose()
}

/// Replaces the sealed value of one authenticator secret row (key rotation).
///
/// # Errors
///
/// Database errors.
pub fn reseal_two_step(
    conn: &Conn,
    user_id: i64,
    kind: TwoStepSecretKind,
    sealed: &Sealed,
) -> Result<()> {
    let table = match kind {
        TwoStepSecretKind::Confirmed => "two_step_credentials",
        TwoStepSecretKind::Unconfirmed => "two_step_pending_secrets",
    };
    conn.execute(
        &format!(
            "UPDATE {table} SET key_id = ?2, algorithm = ?3, nonce = ?4, ciphertext = ?5
              WHERE user_id = ?1"
        ),
        params![
            user_id,
            sealed.key_id,
            SECRET_ALGORITHM,
            sealed.nonce,
            sealed.ciphertext
        ],
    )?;
    Ok(())
}

pub(crate) fn has_version_table(conn: &Conn, schema: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pg_tables
                         WHERE schemaname::text = ?1 AND tablename = 'schema_version')",
        params![schema],
        |r| r.get(0),
    )?)
}

/// Whether the schema `config` names already holds a store at some version
/// (a `schema_version` above 0): the server's or the mail engine's. Used by
/// the start-up check of the old files (`import::check_old_files`).
/// Connects on a thread of its own, with `config`'s settings; never creates
/// or changes anything.
///
/// # Errors
///
/// Database errors, or no schema in `config`.
pub fn schema_in_use(config: &PgConfig) -> Result<bool> {
    let schema = config.schema().context("no database schema configured")?;
    off_runtime(|| {
        let conn = Conn::connect(config)
            .with_context(|| format!("cannot connect to the database (schema \"{schema}\")"))?;
        Ok(has_version_table(&conn, schema)? && schema_version(&conn)? > 0)
    })
}

/// Connects to the server's schema for a maintenance command, next to a server
/// that may be running: never creates or migrates it (refuses unless its schema
/// is exactly this version's). Writes wait for the running server's write lock
/// (see [`write_tx`]) up to the connection's lock timeout. The audit log uses the
/// default [`AuditLimits`]. Call it off any async runtime worker thread.
///
/// # Errors
///
/// No schema, another schema version, or database errors.
pub fn open_existing(config: &PgConfig) -> Result<Conn> {
    let schema = config
        .schema()
        .context("no database schema configured for the server")?;
    let conn = connect(
        &config
            .clone()
            .with_idle_in_transaction_timeout(Some(IDLE_IN_TRANSACTION_TIMEOUT)),
        AuditLimits::default(),
    )?;
    anyhow::ensure!(
        has_version_table(&conn, schema)?,
        "no server tables in the database schema \"{schema}\"; check WEMAILIT_DATABASE_URL \
         (the database) and WEMAILIT_DATABASE_SCHEMA (the schema, default {DEFAULT_SCHEMA})"
    );
    let version = schema_version(&conn)?;
    let known = known_version()?;
    anyhow::ensure!(
        version == known,
        "the server database has schema version {version}, this command needs {known}; \
         start this version of the server once, then run the command again"
    );
    Ok(conn)
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

/// One audit log entry as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    /// Increasing id; pass the smallest one as `before` to page backwards.
    pub id: i64,
    /// When, in Unix seconds.
    pub at: i64,
    /// Who: an email address, `setup`, `system`, or `anonymous` for requests without
    /// a session (what they named is in `details.target`).
    pub actor: String,
    /// What happened, e.g. `setup.completed`, `settings.sign_in.updated`.
    pub action: String,
    /// Client IP address, when the event came from a request.
    pub client_ip: Option<String>,
    /// Event-specific details. Never contains secrets.
    #[schema(value_type = Object)]
    pub details: serde_json::Value,
}

/// A new audit entry.
#[derive(Debug)]
pub struct NewAudit<'a> {
    /// Acting user, if any.
    pub actor_user_id: Option<i64>,
    /// Actor label.
    pub actor: &'a str,
    /// Action.
    pub action: &'a str,
    /// Client IP.
    pub client_ip: Option<&'a str>,
    /// Details (must not contain secrets).
    pub details: serde_json::Value,
}

/// Appends an audit entry, then applies the [`AuditLimits`] given to [`Db::open_with`].
///
/// # Errors
///
/// Database or JSON errors.
pub fn audit(conn: &Conn, e: &NewAudit<'_>, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO audit_log (at, actor_user_id, actor, action, client_ip, details)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            now,
            e.actor_user_id,
            e.actor,
            e.action,
            e.client_ip,
            serde_json::to_string(&e.details)?
        ],
    )?;
    prune_audit_by_age(conn, now)?;
    prune_audit_by_count(conn, None)?;
    // Only a new anonymous entry can take the anonymous ones past their cap.
    if e.actor == ANONYMOUS_ACTOR {
        prune_audit_by_count(conn, Some(ANONYMOUS_ACTOR))?;
    }
    Ok(())
}

/// Records an anonymous event, merging it into a recent entry with the same action
/// and `target` (within [`AUDIT_COALESCE_SECONDS`]): that entry's `details.count`
/// goes up and `details.lastAt` / `details.lastClientIp` are updated. The details
/// should contain `target`.
///
/// # Errors
///
/// Database or JSON errors.
pub fn audit_coalesced(conn: &Conn, e: &NewAudit<'_>, target: &str, now: i64) -> Result<()> {
    coalesce_audit(conn, e, target, None, now)
}

/// [`audit_coalesced`] for an event about one mail `account` of `target`: it is
/// merged only into a recent entry of the same action, target and account
/// (`details.account`), so two accounts of one person get an entry each.
///
/// # Errors
///
/// Database or JSON errors.
pub fn audit_coalesced_for_account(
    conn: &Conn,
    e: &NewAudit<'_>,
    target: &str,
    account: i64,
    now: i64,
) -> Result<()> {
    coalesce_audit(conn, e, target, Some(account), now)
}

fn coalesce_audit(
    conn: &Conn,
    e: &NewAudit<'_>,
    target: &str,
    account: Option<i64>,
    now: i64,
) -> Result<()> {
    // `details` is JSON text; `->>` gives the target as text and `->` the account
    // as a JSON number, compared as JSON (so 7 and 7.0 match, as SQLite's
    // `json_extract` did).
    let found: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, details FROM audit_log
             WHERE at >= ?1 AND action = ?2 AND actor = ?3
               AND details::jsonb ->> 'target' = ?4
               AND (?5::bigint IS NULL OR details::jsonb -> 'account' = to_jsonb(?5::bigint))
             ORDER BY id DESC LIMIT 1",
            params![
                now - AUDIT_COALESCE_SECONDS,
                e.action,
                e.actor,
                target,
                account
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, details)) = found else {
        let mut details = e.details.clone();
        if let Some(obj) = details.as_object_mut() {
            obj.insert("count".to_owned(), 1.into());
        }
        return audit(conn, &NewAudit { details, ..*e }, now);
    };
    let mut details: serde_json::Value = serde_json::from_str(&details)?;
    if let Some(obj) = details.as_object_mut() {
        let count = obj
            .get("count")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(1);
        obj.insert("count".to_owned(), (count + 1).into());
        obj.insert("lastAt".to_owned(), now.into());
        if let Some(ip) = e.client_ip {
            obj.insert("lastClientIp".to_owned(), ip.into());
        }
    }
    conn.execute(
        "UPDATE audit_log SET details = ?2 WHERE id = ?1",
        params![id, serde_json::to_string(&details)?],
    )?;
    Ok(())
}

/// Deletes audit entries beyond the configured age and count, and anonymous entries
/// beyond half the count.
///
/// # Errors
///
/// Database errors.
pub fn prune_audit(conn: &Conn, now: i64) -> Result<()> {
    prune_audit_by_age(conn, now)?;
    prune_audit_by_count(conn, None)?;
    prune_audit_by_count(conn, Some(ANONYMOUS_ACTOR))
}

/// [`prune_audit`] by age: one range lookup on `audit_log_at`.
fn prune_audit_by_age(conn: &Conn, now: i64) -> Result<()> {
    // The limits are session settings made by `connect` (see `AUDIT_MAX_ROWS`);
    // unset (`NULL`) means no limit of that kind.
    conn.execute(
        "DELETE FROM audit_log
         WHERE at < ?1::bigint - NULLIF(current_setting('wemailit.audit_retention', true), '')::bigint",
        params![now],
    )?;
    Ok(())
}

/// [`prune_audit`] by count: all entries (cap `max_rows`), or those of one
/// `actor` (cap `max_rows / 2`).
///
/// By count, not by id arithmetic: identity values are never given back, so a
/// rolled-back insert leaves a gap and `MAX(id) - max_rows` would keep fewer
/// rows than configured. Counting walks up to the cap's number of index
/// entries (100,000 at the default), so it runs only when needed (code review,
/// Part B):
///
/// - The entries hold distinct ids, so while `MAX(id) - MIN(id) + 1` (two
///   index lookups) is within the cap, so is their number, and nothing more
///   is done. For all entries this settles almost every write.
/// - Otherwise the entry just past the cap is looked up (the walk); when there
///   is one, the log is cut down to the cap less 1/64 of it, so the span check
///   settles the next writes again until 1/64 of the cap has been added.
///
/// The log never holds more than the cap. Anonymous entries are pruned only
/// after an anonymous write ([`audit`]); their ids are spread among the
/// others', so their span check settles less, and an anonymous write may walk
/// up to its cap (`max_rows / 2`) of the `audit_log_actor` index.
fn prune_audit_by_count(conn: &Conn, actor: Option<&str>) -> Result<()> {
    // Separate statements for the two cases, so each plan uses its index
    // (`audit_log_actor (actor, id)` for one actor). The cap is unset (no
    // limit) when the session setting is.
    let (filter, and_filter, divisor) = match actor {
        None => ("", "", 1),
        Some(_) => ("WHERE actor = ?1", "AND actor = ?1", 2),
    };
    let cap = format!(
        "(NULLIF(current_setting('wemailit.audit_max_rows', true), '')::bigint / {divisor})"
    );
    let args: Vec<&str> = actor.into_iter().collect();
    let over: Option<bool> = conn.query_row(
        &format!("SELECT MAX(id) - MIN(id) + 1 > {cap} FROM audit_log {filter}"),
        args.as_slice(),
        |r| r.get(0),
    )?;
    if over != Some(true) {
        return Ok(());
    }
    let past_cap: Option<i64> = conn
        .query_row(
            &format!("SELECT id FROM audit_log {filter} ORDER BY id DESC LIMIT 1 OFFSET {cap}"),
            args.as_slice(),
            |r| r.get(0),
        )
        .optional()?;
    if past_cap.is_none() {
        return Ok(());
    }
    conn.execute(
        &format!(
            "DELETE FROM audit_log WHERE id <= (
                 SELECT id FROM audit_log {filter}
                 ORDER BY id DESC LIMIT 1 OFFSET {cap} - {cap} / 64) {and_filter}"
        ),
        args.as_slice(),
    )?;
    Ok(())
}

/// Number of audit entries.
///
/// # Errors
///
/// Database errors.
pub fn audit_count(conn: &Conn) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM audit_log", [], |r| r.get(0))?)
}

/// Audit entries, newest first.
///
/// # Errors
///
/// Database or JSON errors.
pub fn audit_entries(conn: &Conn, limit: u32, before: Option<i64>) -> Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, client_ip, details FROM audit_log
         WHERE ?1::bigint IS NULL OR id < ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![before, limit], |r| {
            Ok((
                r.get::<i64>(0)?,
                r.get::<i64>(1)?,
                r.get::<String>(2)?,
                r.get::<String>(3)?,
                r.get::<Option<String>>(4)?,
                r.get::<String>(5)?,
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(id, at, actor, action, client_ip, details)| {
            Ok(AuditEntry {
                id,
                at,
                actor,
                action,
                client_ip,
                details: serde_json::from_str(&details)?,
            })
        })
        .collect()
}
