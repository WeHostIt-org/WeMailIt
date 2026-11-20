//! The server database: a SQLite file (`<data dir>/server.db`), separate from the mail
//! store. All SQL lives in this module.
//!
//! Tables (see [`MIGRATIONS`]):
//!
//! | Table | Contents |
//! |---|---|
//! | `setup_state` | One row: hash of the current setup code, wrong attempts, when setup completed |
//! | `setup_sessions` | Hashes of setup-session tokens and their expiry |
//! | `users` | People: public id, email, name, role, disabled, pending two-step set-up |
//! | `password_credentials` | Argon2id PHC strings, one per user with a local password |
//! | `sessions` | Hashes of session tokens, kind, sign-in method, created / last seen / absolute expiry |
//! | `server_settings` | One row: default language and theme |
//! | `mail_server` | One row when a mail server is configured |
//! | `sign_in_methods` | One row per method with its settings as JSON |
//! | `sso_providers` | `OpenID` Connect providers (client secrets are in `encrypted_secrets`) |
//! | `encrypted_secrets` | AES-256-GCM ciphertexts by slot name, with key id and nonce |
//! | `mail_secrets` | Mail account passwords: AES-256-GCM ciphertexts by (owner, account, kind), tied to a user |
//! | `audit_log` | Security-relevant events; never contains secrets; capped by [`AuditLimits`] |
//!
//! The connection uses `foreign_keys=ON` and `secure_delete=ON` (deleted rows are
//! overwritten, so replaced secrets and hashes do not linger in free pages).
//! The database file is created with owner-only permissions on Unix.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use utoipa::ToSchema;

use crate::crypto::{create_private_file, Sealed, SECRET_ALGORITHM};
use crate::settings::{
    Endpoint, GeneralSettings, LocalAccountsSettings, MailServer, MailboxLoginSettings,
    NewPeoplePolicy, SsoProviderType,
};

/// File name of the server database inside the data directory.
pub const DB_FILE_NAME: &str = "server.db";

/// Versioned schema migrations. Entry `i` upgrades `user_version` `i` to `i + 1`.
pub const MIGRATIONS: &[&str] = &[
    r"
CREATE TABLE setup_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    code_hash BLOB,
    code_failures INTEGER NOT NULL DEFAULT 0,
    code_created_at INTEGER,
    completed_at INTEGER
) STRICT;
INSERT INTO setup_state (id) VALUES (1);

CREATE TABLE setup_sessions (
    token_hash BLOB PRIMARY KEY,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;

CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    public_id TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('administrator', 'user')),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    two_step_setup_required INTEGER NOT NULL DEFAULT 0 CHECK (two_step_setup_required IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE password_credentials (
    user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    phc TEXT NOT NULL,
    changed_at INTEGER NOT NULL
) STRICT;

CREATE TABLE sessions (
    token_hash BLOB PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('standard', 'recovery')),
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    idle_timeout INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    client_ip TEXT
) STRICT;
CREATE INDEX sessions_by_user ON sessions (user_id);

CREATE TABLE server_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    settings TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE mail_server (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    kind TEXT NOT NULL CHECK (kind IN ('mailcow', 'other')),
    mailcow_host TEXT,
    imap TEXT,
    smtp TEXT,
    sieve_host TEXT,
    dav_url TEXT,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE sign_in_methods (
    method TEXT PRIMARY KEY CHECK (method IN ('local_accounts', 'mailbox_login', 'single_sign_on')),
    settings TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE sso_providers (
    id INTEGER PRIMARY KEY,
    public_id TEXT NOT NULL UNIQUE,
    slug TEXT NOT NULL UNIQUE,
    position INTEGER NOT NULL,
    provider_type TEXT NOT NULL,
    button_name TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    scopes TEXT NOT NULL,
    email_claim TEXT NOT NULL,
    admin_group TEXT,
    new_people TEXT NOT NULL,
    require_verified_email INTEGER NOT NULL CHECK (require_verified_email IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE encrypted_secrets (
    name TEXT PRIMARY KEY,
    key_id TEXT NOT NULL,
    algorithm TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    actor_user_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    client_ip TEXT,
    details TEXT NOT NULL
) STRICT;
",
    r"
ALTER TABLE sessions ADD COLUMN method TEXT NOT NULL DEFAULT 'local_accounts';
UPDATE sessions SET method = 'recovery' WHERE kind = 'recovery';
CREATE INDEX sessions_by_method ON sessions (method);
CREATE INDEX audit_log_at ON audit_log (at);
CREATE INDEX audit_log_actor ON audit_log (actor, id);
",
    // Mail account passwords (the engine's secret store). The row key is the
    // engine's (owner, account, kind); the AEAD associated data names all three, so
    // a ciphertext copied to another row does not open. `user_id` ties each row to
    // its user: deleting the user deletes the rows (cascade), disabling the user
    // deletes them (trigger).
    r"
CREATE TABLE mail_secrets (
    owner TEXT NOT NULL,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    account INTEGER NOT NULL,
    kind TEXT NOT NULL,
    key_id TEXT NOT NULL,
    algorithm TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (owner, account, kind)
) STRICT;
CREATE INDEX mail_secrets_by_user ON mail_secrets (user_id);
CREATE TRIGGER mail_secrets_user_disabled AFTER UPDATE OF disabled ON users
WHEN NEW.disabled = 1
BEGIN
    DELETE FROM mail_secrets WHERE user_id = NEW.id;
END;
",
    // Which mail server vouched for what. A Mailbox Login session records the IMAP
    // server that checked its password (`verified_endpoint`, a
    // `ServerEndpoint::fingerprint`) and opens only accounts at that server; a
    // stored mail password records the Mail Server it was checked against and a
    // random `version` for compare-and-delete. Mailbox Login sessions from before
    // this have no record and are ended. `users.origin` marks people created by
    // Mailbox Login (for the cap on them); people without a WeMailIt password are
    // assumed to be such. `mail_server.private_network`: the administrator stated
    // that the Mail Server is on a private network.
    r"
ALTER TABLE sessions ADD COLUMN verified_endpoint TEXT;
ALTER TABLE mail_secrets ADD COLUMN verified_endpoint TEXT;
ALTER TABLE mail_secrets ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mail_server ADD COLUMN private_network INTEGER NOT NULL DEFAULT 0
    CHECK (private_network IN (0, 1));
ALTER TABLE users ADD COLUMN origin TEXT;
UPDATE users SET origin = 'mailbox_login'
 WHERE role = 'user' AND id NOT IN (SELECT user_id FROM password_credentials);
DELETE FROM sessions WHERE method = 'mailbox_login';
",
];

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

/// Shared handle to the database. SQL runs on Tokio's blocking pool under a mutex
/// (one connection; the server's write volume is tiny).
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Db")
    }
}

impl Db {
    /// Opens (creating if needed) and migrates the database in `data_dir`.
    ///
    /// # Errors
    ///
    /// I/O or SQLite errors, or a database newer than this server.
    pub fn open(data_dir: &Path) -> Result<Self> {
        Self::open_with(data_dir, AuditLimits::default())
    }

    /// [`Db::open`] with explicit audit log limits.
    ///
    /// # Errors
    ///
    /// I/O or SQLite errors, or a database newer than this server.
    pub fn open_with(data_dir: &Path, audit_limits: AuditLimits) -> Result<Self> {
        let path = data_dir.join(DB_FILE_NAME);
        if !path.exists() {
            create_private_file(&path)
                .with_context(|| format!("cannot create {}", path.display()))?;
        }
        let mut conn =
            Connection::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA temp_store = MEMORY;",
        )?;
        migrate(&mut conn)?;
        // The limits live in a per-connection temporary table so `audit` can apply
        // them without every caller passing them along.
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS audit_config (
                 max_rows INTEGER NOT NULL, retention INTEGER
             );
             DELETE FROM temp.audit_config;",
        )?;
        let retention = (audit_limits.retention_days > 0)
            .then(|| i64::from(audit_limits.retention_days) * 86_400);
        conn.execute(
            "INSERT INTO temp.audit_config (max_rows, retention) VALUES (?1, ?2)",
            params![i64::from(audit_limits.max_rows.max(2)), retention],
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Runs `f` with the connection on the blocking pool.
    ///
    /// # Errors
    ///
    /// Whatever `f` returns, or a failed task.
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| anyhow!("database lock poisoned"))?;
            f(&mut guard)
        })
        .await
        .context("database task failed")?
    }

    /// Runs `f` synchronously (start-up only).
    ///
    /// # Errors
    ///
    /// Whatever `f` returns.
    pub fn call_sync<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| anyhow!("database lock poisoned"))?;
        f(&mut guard)
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let known = i64::try_from(MIGRATIONS.len())?;
    anyhow::ensure!(
        version <= known,
        "the server database has schema version {version}, newer than this server ({known}); upgrade WeMailIt"
    );
    for (i, sql) in MIGRATIONS
        .iter()
        .enumerate()
        .skip(usize::try_from(version)?)
    {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("migration {} failed", i + 1))?;
        tx.pragma_update(None, "user_version", i64::try_from(i + 1)?)?;
        tx.commit()?;
    }
    Ok(())
}

/// Starts a write transaction that takes the write lock immediately.
///
/// # Errors
///
/// SQLite errors.
pub fn write_tx(conn: &mut Connection) -> Result<Transaction<'_>> {
    Ok(conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?)
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

/// Whether first-time setup has completed.
///
/// # Errors
///
/// SQLite errors.
pub fn setup_completed(conn: &Connection) -> Result<bool> {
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
/// SQLite errors.
pub fn setup_code(conn: &Connection) -> Result<Option<(Vec<u8>, u32)>> {
    Ok(conn
        .query_row(
            "SELECT code_hash, code_failures FROM setup_state
             WHERE id = 1 AND completed_at IS NULL AND code_hash IS NOT NULL",
            [],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, u32>(1)?)),
        )
        .optional()?)
}

/// Replaces the setup code hash, resets the wrong-attempt counter and ends every
/// setup session: a setup session never outlives the code it was opened with.
///
/// # Errors
///
/// SQLite errors.
pub fn set_setup_code(conn: &Connection, hash: &[u8], now: i64) -> Result<()> {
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
/// SQLite errors.
pub fn set_setup_failures(conn: &Connection, failures: u32) -> Result<()> {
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
/// SQLite errors.
pub fn mark_setup_completed(conn: &Connection, now: i64) -> Result<bool> {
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
/// SQLite errors.
pub fn insert_setup_session(
    conn: &Connection,
    hash: &[u8],
    now: i64,
    expires_at: i64,
) -> Result<()> {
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
/// SQLite errors.
pub fn setup_session_expiry(conn: &Connection, hash: &[u8], now: i64) -> Result<Option<i64>> {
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
/// SQLite errors.
pub fn purge_expired(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM setup_sessions WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM sessions WHERE expires_at <= ?1 OR last_seen_at + idle_timeout <= ?1",
        params![now],
    )?;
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
    /// Two-step verification must be set up at next sign-in.
    pub two_step_setup_required: bool,
}

const USER_COLS: &str =
    "u.id, u.public_id, u.email, u.name, u.role, u.disabled, u.two_step_setup_required";

fn user_from_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(i64, String, String, String, String, bool, bool)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

fn build_user(t: (i64, String, String, String, String, bool, bool)) -> Result<User> {
    Ok(User {
        id: t.0,
        public_id: t.1,
        email: t.2,
        name: t.3,
        role: Role::parse(&t.4)?,
        disabled: t.5,
        two_step_setup_required: t.6,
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
/// SQLite errors, including a duplicate email address.
pub fn insert_user(conn: &Connection, u: &NewUser<'_>, now: i64) -> Result<i64> {
    conn.execute(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![u.public_id, u.email, u.name, u.role.as_str(), u.two_step_setup_required, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// `users.origin` of people created by Mailbox Login.
pub const ORIGIN_MAILBOX_LOGIN: &str = "mailbox_login";

/// The user with this normalised email, created (role `user`, no WeMailIt
/// password, origin [`ORIGIN_MAILBOX_LOGIN`]) if there is none and fewer than
/// `max_created` people were created that way. Returns the user and whether it
/// was created, or `None` when there is no such user and the cap is reached.
///
/// # Errors
///
/// SQLite errors.
pub fn find_or_create_mailbox_user(
    conn: &Connection,
    email: &str,
    new_public_id: &str,
    name: &str,
    max_created: u32,
    now: i64,
) -> Result<Option<(User, bool)>> {
    let created = conn.execute(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at, updated_at, origin)
         SELECT ?1, ?2, ?3, 'user', 0, ?4, ?4, ?6
          WHERE (SELECT COUNT(*) FROM users WHERE origin = ?6) < ?5
         ON CONFLICT (email) DO NOTHING",
        params![new_public_id, email, name, now, max_created, ORIGIN_MAILBOX_LOGIN],
    )? == 1;
    Ok(user_with_password(conn, email)?.map(|(user, _)| (user, created)))
}

/// Stores or replaces a user's password hash.
///
/// # Errors
///
/// SQLite errors.
pub fn set_password(conn: &Connection, user_id: i64, phc: &str, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO password_credentials (user_id, phc, changed_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET phc = excluded.phc, changed_at = excluded.changed_at",
        params![user_id, phc, now],
    )?;
    Ok(())
}

/// A user and their password hash, by normalised email.
///
/// # Errors
///
/// SQLite errors.
pub fn user_with_password(
    conn: &Connection,
    email: &str,
) -> Result<Option<(User, Option<String>)>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, p.phc FROM users u
                 LEFT JOIN password_credentials p ON p.user_id = u.id WHERE u.email = ?1"
            ),
            params![email],
            |r| Ok((user_from_row(r)?, r.get::<_, Option<String>>(7)?)),
        )
        .optional()?;
    row.map(|(u, p)| Ok((build_user(u)?, p))).transpose()
}

/// A user's password hash by internal id.
///
/// # Errors
///
/// SQLite errors.
pub fn password_of(conn: &Connection, user_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT phc FROM password_credentials WHERE user_id = ?1",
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
    fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Recovery => "recovery",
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
}

/// Session method of a password sign-in with Local Accounts (and of the session
/// started by setup).
pub const SESSION_METHOD_LOCAL: &str = "local_accounts";
/// Session method of the administrator recovery sign-in.
pub const SESSION_METHOD_RECOVERY: &str = "recovery";
/// Session method of Mailbox Login (not available yet).
pub const SESSION_METHOD_MAILBOX: &str = "mailbox_login";

/// Session method of a Single Sign-On sign-in through one provider (not available
/// yet).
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
/// SQLite errors.
pub fn insert_session(conn: &Connection, s: &NewSession<'_>, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at, idle_timeout, expires_at, client_ip, method)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8)",
        params![s.token_hash, s.user_id, s.kind.as_str(), now, s.idle_timeout, s.expires_at, s.client_ip, s.method],
    )?;
    conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND token_hash NOT IN (
             SELECT token_hash FROM sessions WHERE user_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT ?2)",
        params![s.user_id, MAX_SESSIONS_PER_USER],
    )?;
    Ok(())
}

/// A session by token hash if it has not expired (idle or absolute) and its user is
/// not disabled. Refreshes `last_seen_at` when it is more than a minute old.
///
/// # Errors
///
/// SQLite errors.
pub fn live_session(conn: &Connection, hash: &[u8], now: i64) -> Result<Option<Session>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, s.kind, s.last_seen_at, s.idle_timeout, s.expires_at
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2
                   AND s.last_seen_at + s.idle_timeout > ?2 AND u.disabled = 0"
            ),
            params![hash, now],
            |r| {
                Ok((
                    user_from_row(r)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            },
        )
        .optional()?;
    let Some((u, kind, last_seen_at, idle_timeout, expires_at)) = row else {
        return Ok(None);
    };
    let kind = match kind.as_str() {
        "standard" => SessionKind::Standard,
        "recovery" => SessionKind::Recovery,
        other => return Err(anyhow!("unknown session kind {other:?} in database")),
    };
    let mut last_seen_at = last_seen_at;
    if now - last_seen_at >= 60 {
        conn.execute(
            "UPDATE sessions SET last_seen_at = ?2 WHERE token_hash = ?1",
            params![hash, now],
        )?;
        last_seen_at = now;
    }
    Ok(Some(Session {
        user: build_user(u)?,
        kind,
        last_seen_at,
        idle_timeout,
        expires_at,
    }))
}

/// Deletes one session.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_session(conn: &Connection, hash: &[u8]) -> Result<()> {
    conn.execute("DELETE FROM sessions WHERE token_hash = ?1", params![hash])?;
    Ok(())
}

/// Deletes all sessions of a user.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_user_sessions(conn: &Connection, user_id: i64) -> Result<()> {
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])?;
    Ok(())
}

/// Deletes the sessions of one user that were signed in with `method`. Returns how
/// many were deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_user_method_sessions(conn: &Connection, user_id: i64, method: &str) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND method = ?2",
        params![user_id, method],
    )?)
}

/// A user by internal id.
///
/// # Errors
///
/// SQLite errors.
pub fn user_by_id(conn: &Connection, user_id: i64) -> Result<Option<User>> {
    let row = conn
        .query_row(
            &format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?1"),
            params![user_id],
            user_from_row,
        )
        .optional()?;
    row.map(build_user).transpose()
}

/// The sign-in method of a session.
///
/// # Errors
///
/// SQLite errors.
pub fn session_method(conn: &Connection, hash: &[u8]) -> Result<Option<String>> {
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
/// SQLite errors.
pub fn session_origin(conn: &Connection, hash: &[u8]) -> Result<Option<SessionOrigin>> {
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

/// Records which IMAP server checked the password of a (Mailbox Login) session.
///
/// # Errors
///
/// SQLite errors.
pub fn set_session_verified_endpoint(
    conn: &Connection,
    hash: &[u8],
    endpoint: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET verified_endpoint = ?2 WHERE token_hash = ?1",
        params![hash, endpoint],
    )?;
    Ok(())
}

/// Deletes the sessions of one user signed in with `method` and created before
/// `created_before`. Returns how many were deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_user_method_sessions_before(
    conn: &Connection,
    user_id: i64,
    method: &str,
    created_before: i64,
) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM sessions WHERE user_id = ?1 AND method = ?2 AND created_at < ?3",
        params![user_id, method, created_before],
    )?)
}

/// Deletes every session that was signed in with `method` (an exact method, or with
/// `prefix = true` every method starting with it), except the session `keep`.
/// Returns how many were deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_method_sessions(
    conn: &Connection,
    method: &str,
    prefix: bool,
    keep: &[u8],
) -> Result<usize> {
    let n = if prefix {
        conn.execute(
            "DELETE FROM sessions WHERE substr(method, 1, length(?1)) = ?1 AND token_hash != ?2",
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
/// SQLite or JSON errors.
pub fn general(conn: &Connection) -> Result<GeneralSettings> {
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
/// SQLite or JSON errors.
pub fn put_general(conn: &Connection, g: &GeneralSettings, now: i64) -> Result<()> {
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
/// SQLite or JSON errors.
pub fn mail_server(conn: &Connection) -> Result<Option<MailServer>> {
    let row = conn
        .query_row(
            "SELECT kind, mailcow_host, imap, smtp, sieve_host, dav_url FROM mail_server WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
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
/// SQLite or JSON errors.
pub fn put_mail_server(conn: &Connection, m: &MailServer, now: i64) -> Result<()> {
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
        "INSERT OR REPLACE INTO mail_server (id, kind, mailcow_host, imap, smtp, sieve_host, dav_url, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![kind, host, imap, smtp, sieve, dav, now],
    )?;
    Ok(())
}

/// Whether the administrator stated that the Mail Server is on a private network
/// (`false` without a Mail Server).
///
/// # Errors
///
/// SQLite errors.
pub fn mail_server_private_network(conn: &Connection) -> Result<bool> {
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
/// SQLite errors.
pub fn set_mail_server_private_network(conn: &Connection, private_network: bool) -> Result<()> {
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
/// SQLite errors.
pub fn delete_mail_server(conn: &Connection) -> Result<()> {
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
}

#[derive(serde::Deserialize, Serialize)]
struct SsoSettings {
    enabled: bool,
}

/// The stored sign-in settings, or `None` before setup.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn sign_in(conn: &Connection) -> Result<Option<StoredSignIn>> {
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
    Ok(Some(StoredSignIn {
        local: serde_json::from_str(&l)?,
        mailbox: serde_json::from_str(&m)?,
        sso_enabled: serde_json::from_str::<SsoSettings>(&s)?.enabled,
    }))
}

/// Saves the sign-in settings.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn put_sign_in(conn: &Connection, s: &StoredSignIn, now: i64) -> Result<()> {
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
    /// New people policy.
    pub new_people: NewPeoplePolicy,
    /// Require verified email.
    pub require_verified_email: bool,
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
/// SQLite or JSON errors.
pub fn providers(conn: &Connection) -> Result<Vec<StoredProvider>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, slug, provider_type, button_name, issuer, client_id, scopes,
                email_claim, admin_group, new_people, require_verified_email
         FROM sso_providers ORDER BY position, id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, bool>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
                new_people: enum_from_str(&t.9)?,
                require_verified_email: t.10,
            })
        })
        .collect()
}

/// Inserts or updates a provider (by public id) at `position`.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn upsert_provider(
    conn: &Connection,
    p: &StoredProvider,
    position: i64,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name, issuer,
             client_id, scopes, email_claim, admin_group, new_people, require_verified_email,
             created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
         ON CONFLICT (public_id) DO UPDATE SET
             position = excluded.position, provider_type = excluded.provider_type,
             button_name = excluded.button_name, issuer = excluded.issuer,
             client_id = excluded.client_id, scopes = excluded.scopes,
             email_claim = excluded.email_claim, admin_group = excluded.admin_group,
             new_people = excluded.new_people,
             require_verified_email = excluded.require_verified_email,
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
            now
        ],
    )?;
    Ok(())
}

/// Deletes a provider and its client secret.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_provider(conn: &Connection, public_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM sso_providers WHERE public_id = ?1",
        params![public_id],
    )?;
    delete_secret(conn, &sso_secret_name(public_id))
}

// ---------------------------------------------------------------------------
// Encrypted secrets
// ---------------------------------------------------------------------------

/// Stores a sealed secret under `name`.
///
/// # Errors
///
/// SQLite errors.
pub fn put_secret(conn: &Connection, name: &str, sealed: &Sealed, now: i64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO encrypted_secrets (name, key_id, algorithm, nonce, ciphertext, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![name, sealed.key_id, SECRET_ALGORITHM, sealed.nonce, sealed.ciphertext, now],
    )?;
    Ok(())
}

/// Loads a sealed secret.
///
/// # Errors
///
/// SQLite errors, or an unknown algorithm.
pub fn get_secret(conn: &Connection, name: &str) -> Result<Option<Sealed>> {
    let row = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext FROM encrypted_secrets WHERE name = ?1",
            params![name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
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
/// SQLite errors.
pub fn secret_exists(conn: &Connection, name: &str) -> Result<bool> {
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
/// SQLite errors.
pub fn delete_secret(conn: &Connection, name: &str) -> Result<()> {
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
/// SQLite errors.
pub fn secret_key_ids(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT name, key_id FROM encrypted_secrets ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
/// SQLite errors.
pub fn put_mail_secret(
    conn: &Connection,
    row: &MailSecretRow,
    sealed: &Sealed,
    stamp: &MailSecretStamp,
    now: i64,
) -> Result<bool> {
    let n = conn.execute(
        "INSERT INTO mail_secrets
             (owner, user_id, account, kind, key_id, algorithm, nonce, ciphertext, updated_at,
              verified_endpoint, version)
         SELECT ?1, u.id, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 FROM users u
          WHERE 'user:' || u.public_id = ?1 AND u.disabled = 0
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
/// SQLite errors.
pub fn mail_secret_versions(conn: &Connection, owner: &str) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT account, version FROM mail_secrets WHERE owner = ?1 AND kind = 'imap-password'",
    )?;
    let rows = stmt
        .query_map(params![owner], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Deletes every mail secret of one account of `owner`, but only if its IMAP
/// password still has `version`. Returns how many were deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_mail_account_secrets_if_version(
    conn: &Connection,
    owner: &str,
    account: i64,
    version: i64,
) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE owner = ?1 AND account = ?2
           AND EXISTS (SELECT 1 FROM mail_secrets WHERE owner = ?1 AND account = ?2
                         AND kind = 'imap-password' AND version = ?3)",
        params![owner, account, version],
    )?)
}

/// When the IMAP password of one account of `owner` was stored, if it is.
///
/// # Errors
///
/// SQLite errors.
pub fn mail_secret_updated_at(conn: &Connection, owner: &str, account: i64) -> Result<Option<i64>> {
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
/// SQLite errors.
pub fn delete_mail_secrets_verified_at(conn: &Connection, endpoint: &str) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE verified_endpoint IS NULL OR verified_endpoint = ?1",
        params![endpoint],
    )?)
}

/// Loads the sealed mail secret of `row`.
///
/// # Errors
///
/// SQLite errors, or an unknown algorithm.
pub fn get_mail_secret(conn: &Connection, row: &MailSecretRow) -> Result<Option<Sealed>> {
    let found = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext FROM mail_secrets
              WHERE owner = ?1 AND account = ?2 AND kind = ?3",
            params![row.owner, row.account, row.kind],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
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
/// SQLite errors.
pub fn delete_mail_secret(conn: &Connection, row: &MailSecretRow) -> Result<()> {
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
/// SQLite errors.
pub fn delete_mail_account_secrets(conn: &Connection, owner: &str, account: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM mail_secrets WHERE owner = ?1 AND account = ?2",
        params![owner, account],
    )?)
}

/// Every mail secret row with its key id.
///
/// # Errors
///
/// SQLite errors.
pub fn mail_secret_key_ids(conn: &Connection) -> Result<Vec<(MailSecretRow, String)>> {
    let mut stmt = conn.prepare(
        "SELECT owner, account, kind, key_id FROM mail_secrets ORDER BY owner, account, kind",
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
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Replaces the sealed value of an existing mail secret row (key rotation).
///
/// # Errors
///
/// SQLite errors.
pub fn reseal_mail_secret(
    conn: &Connection,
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
/// SQLite or JSON errors.
pub fn audit(conn: &Connection, e: &NewAudit<'_>, now: i64) -> Result<()> {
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
    prune_audit(conn, now)
}

/// Records an anonymous event, merging it into a recent entry with the same action
/// and `target` (within [`AUDIT_COALESCE_SECONDS`]): that entry's `details.count`
/// goes up and `details.lastAt` / `details.lastClientIp` are updated. The details
/// should contain `target`.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn audit_coalesced(conn: &Connection, e: &NewAudit<'_>, target: &str, now: i64) -> Result<()> {
    let found: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, details FROM audit_log
             WHERE at >= ?1 AND action = ?2 AND actor = ?3
               AND json_extract(details, '$.target') = ?4
             ORDER BY id DESC LIMIT 1",
            params![now - AUDIT_COALESCE_SECONDS, e.action, e.actor, target],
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
/// SQLite errors.
pub fn prune_audit(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM audit_log WHERE at < ?1 - (SELECT retention FROM temp.audit_config)",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM audit_log WHERE id <=
             (SELECT MAX(id) FROM audit_log) - (SELECT max_rows FROM temp.audit_config)",
        [],
    )?;
    conn.execute(
        "DELETE FROM audit_log WHERE actor = ?1 AND id <= (
             SELECT id FROM audit_log WHERE actor = ?1 ORDER BY id DESC
             LIMIT 1 OFFSET COALESCE((SELECT max_rows / 2 FROM temp.audit_config), 9223372036854775807))",
        params![ANONYMOUS_ACTOR],
    )?;
    Ok(())
}

/// Number of audit entries.
///
/// # Errors
///
/// SQLite errors.
pub fn audit_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM audit_log", [], |r| r.get(0))?)
}

/// Audit entries, newest first.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn audit_entries(
    conn: &Connection,
    limit: u32,
    before: Option<i64>,
) -> Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, client_ip, details FROM audit_log
         WHERE ?1 IS NULL OR id < ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![before, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
