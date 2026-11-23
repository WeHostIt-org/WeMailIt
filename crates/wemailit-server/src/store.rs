//! The server database: a SQLite file (`<data dir>/server.db`), separate from the mail
//! store. All SQL lives in this module.
//!
//! Tables (see [`MIGRATIONS`]):
//!
//! | Table | Contents |
//! |---|---|
//! | `setup_state` | One row: hash of the current setup code, wrong attempts, when setup completed |
//! | `setup_sessions` | Hashes of setup-session tokens and their expiry |
//! | `users` | People: public id, email, name, role, disabled, two-step set-up asked, last two-step reset, provisional (an added person whose first single sign-on waits for its second step: not a person yet, deleted if that sign-in is abandoned) |
//! | `password_credentials` | Argon2id PHC strings, one per user with a local password |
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
    // Two-step verification. Sessions record their second step, get an opaque id
    // for the person's own session list, a short label ("Firefox On Linux") and
    // the end of their "Confirm It Is You" proof. A pending sign-in (password
    // accepted, second step outstanding) is not a session and lives in its own
    // table. Authenticator secrets are sealed with the master key (AAD names the
    // person); recovery codes and trusted-browser tokens are stored only as keyed
    // or plain hashes. Existing sessions keep working: they get `none` as their
    // second step and a random id.
    r"
ALTER TABLE sessions ADD COLUMN second_step TEXT NOT NULL DEFAULT 'none'
    CHECK (second_step IN ('none', 'code', 'recovery_code', 'trusted_browser'));
ALTER TABLE sessions ADD COLUMN public_id TEXT;
ALTER TABLE sessions ADD COLUMN label TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN confirmed_until INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET public_id = lower(hex(randomblob(12))) WHERE public_id IS NULL;
CREATE UNIQUE INDEX sessions_public_id ON sessions (public_id);
ALTER TABLE users ADD COLUMN two_step_reset_at INTEGER;
ALTER TABLE users ADD COLUMN two_step_reset_by TEXT;

CREATE TABLE pending_sign_ins (
    token_hash BLOB PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('standard', 'recovery')),
    method TEXT NOT NULL,
    verified_endpoint TEXT,
    stage TEXT NOT NULL CHECK (stage IN ('code', 'set_up', 'codes')),
    second_step TEXT NOT NULL DEFAULT 'none'
        CHECK (second_step IN ('none', 'code', 'recovery_code', 'trusted_browser')),
    required_for TEXT CHECK (required_for IN ('administrators', 'everyone', 'you')),
    codes_reason TEXT CHECK (codes_reason IN ('set_up', 'none_left')),
    client_ip TEXT,
    label TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX pending_sign_ins_by_user ON pending_sign_ins (user_id);

CREATE TABLE two_step_credentials (
    user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    key_id TEXT NOT NULL,
    algorithm TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    last_step INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
) STRICT;

CREATE TABLE two_step_pending_secrets (
    user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    owner_hash BLOB NOT NULL,
    key_id TEXT NOT NULL,
    algorithm TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;

CREATE TABLE recovery_codes (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code_hash BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, code_hash)
) STRICT;

CREATE TABLE trusted_browsers (
    token_hash BLOB PRIMARY KEY,
    public_id TEXT NOT NULL UNIQUE,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    client_ip TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_used_at INTEGER
) STRICT;
CREATE INDEX trusted_browsers_by_user ON trusted_browsers (user_id);

CREATE TABLE two_step_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    ask_after_mailbox_login INTEGER NOT NULL DEFAULT 1 CHECK (ask_after_mailbox_login IN (0, 1)),
    ask_after_single_sign_on INTEGER NOT NULL DEFAULT 0 CHECK (ask_after_single_sign_on IN (0, 1)),
    allow_trusted_browsers INTEGER NOT NULL DEFAULT 1 CHECK (allow_trusted_browsers IN (0, 1)),
    updated_at INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO two_step_settings (id) VALUES (1);

CREATE TRIGGER two_step_user_disabled AFTER UPDATE OF disabled ON users
WHEN NEW.disabled = 1
BEGIN
    DELETE FROM pending_sign_ins WHERE user_id = NEW.id;
    DELETE FROM trusted_browsers WHERE user_id = NEW.id;
END;
",
    // Single sign-on. A person is found by the identity provider's (issuer,
    // subject), never by email address: `sso_identities` links one subject at one
    // provider (with the issuer and client id it was issued under) to one person.
    // Links are made only when single sign-on creates the person. Changing a
    // provider's issuer or client id deletes its links. `private_network`: the
    // administrator stated that the provider's issuer host is on a private network.
    r"
ALTER TABLE sso_providers ADD COLUMN private_network INTEGER NOT NULL DEFAULT 0
    CHECK (private_network IN (0, 1));
CREATE TABLE sso_identities (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    subject TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    UNIQUE (provider_id, issuer, client_id, subject),
    UNIQUE (provider_id, user_id)
) STRICT;
CREATE INDEX sso_identities_by_user ON sso_identities (user_id);
",
    // Re-linking people to single sign-on after their link was removed (the
    // provider's issuer or client id changed). An administrator allows one person
    // to re-link (`sso_relink_allowances`): for 7 days, once, only under the
    // provider's issuer and client id at the time. The triggers withdraw an
    // allowance when the provider's issuer or client id changes, the provider is
    // removed, the person is disabled, or the person is linked. `sso_link_history`
    // keeps, per person and provider, the last sign-in and when the link was
    // removed or a re-link cancelled, for the Single Sign-On page. `relinked`: the
    // link was made by a re-link. `issuer_changed_at`, `client_id_changed_at`: when
    // the administrator last changed them.
    r"
CREATE TABLE sso_relink_allowances (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_by_user_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE (provider_id, user_id)
) STRICT;
CREATE INDEX sso_relink_allowances_by_user ON sso_relink_allowances (user_id);
CREATE INDEX sso_relink_allowances_by_expiry ON sso_relink_allowances (expires_at);

CREATE TABLE sso_link_history (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    last_sign_in_at INTEGER,
    unlinked_at INTEGER,
    relink_cancelled_at INTEGER,
    relink_cancelled_by TEXT,
    PRIMARY KEY (user_id, provider_id)
) STRICT;

ALTER TABLE sso_identities ADD COLUMN relinked INTEGER NOT NULL DEFAULT 0
    CHECK (relinked IN (0, 1));
ALTER TABLE sso_providers ADD COLUMN issuer_changed_at INTEGER;
ALTER TABLE sso_providers ADD COLUMN client_id_changed_at INTEGER;

CREATE TRIGGER sso_relink_provider_changed AFTER UPDATE OF issuer, client_id ON sso_providers
WHEN OLD.issuer IS NOT NEW.issuer OR OLD.client_id IS NOT NEW.client_id
BEGIN
    DELETE FROM sso_relink_allowances WHERE provider_id = NEW.public_id;
END;
CREATE TRIGGER sso_relink_provider_removed AFTER DELETE ON sso_providers
BEGIN
    DELETE FROM sso_relink_allowances WHERE provider_id = OLD.public_id;
    DELETE FROM sso_link_history WHERE provider_id = OLD.public_id;
END;
CREATE TRIGGER sso_relink_user_disabled AFTER UPDATE OF disabled ON users
WHEN NEW.disabled = 1
BEGIN
    DELETE FROM sso_relink_allowances WHERE user_id = NEW.id;
END;
CREATE TRIGGER sso_relink_person_linked AFTER INSERT ON sso_identities
BEGIN
    DELETE FROM sso_relink_allowances
     WHERE user_id = NEW.user_id AND provider_id = NEW.provider_id;
END;
",
    // Re-link hardening. A change of a provider's email claim also withdraws its
    // permissions to re-link. A link to any provider withdraws all of the person's
    // permissions (only people with no link anywhere may re-link). Removing a
    // provider deletes its identity links (they could never match again); links
    // left behind by providers removed earlier are deleted. A pending sign-in can
    // carry an intended re-link (`relink_*`), made only when its second step is
    // done. People unlinked before `sso_link_history` existed have no history
    // row; it is added only where the provider is certain (see `docs/sign-in.md`,
    // "Re-Linking People"): exactly one provider, the person created by single
    // sign-on after it was added and linked nowhere, and no provider removal on
    // record. `unlinked_at` is then the provider's last change.
    r"
DROP TRIGGER sso_relink_provider_changed;
CREATE TRIGGER sso_relink_provider_changed
AFTER UPDATE OF issuer, client_id, email_claim ON sso_providers
WHEN OLD.issuer IS NOT NEW.issuer OR OLD.client_id IS NOT NEW.client_id
  OR OLD.email_claim IS NOT NEW.email_claim
BEGIN
    DELETE FROM sso_relink_allowances WHERE provider_id = NEW.public_id;
END;
DROP TRIGGER sso_relink_provider_removed;
CREATE TRIGGER sso_relink_provider_removed AFTER DELETE ON sso_providers
BEGIN
    DELETE FROM sso_relink_allowances WHERE provider_id = OLD.public_id;
    DELETE FROM sso_link_history WHERE provider_id = OLD.public_id;
    DELETE FROM sso_identities WHERE provider_id = OLD.public_id;
END;
DROP TRIGGER sso_relink_person_linked;
CREATE TRIGGER sso_relink_person_linked AFTER INSERT ON sso_identities
BEGIN
    DELETE FROM sso_relink_allowances WHERE user_id = NEW.user_id;
END;

ALTER TABLE pending_sign_ins ADD COLUMN relink_allowance_id INTEGER;
ALTER TABLE pending_sign_ins ADD COLUMN relink_provider_id TEXT;
ALTER TABLE pending_sign_ins ADD COLUMN relink_issuer TEXT;
ALTER TABLE pending_sign_ins ADD COLUMN relink_client_id TEXT;
ALTER TABLE pending_sign_ins ADD COLUMN relink_subject TEXT;
ALTER TABLE pending_sign_ins ADD COLUMN relink_email TEXT;

INSERT INTO sso_link_history (user_id, provider_id, unlinked_at)
SELECT u.id, p.public_id, p.updated_at FROM users u, sso_providers p
 WHERE (SELECT COUNT(*) FROM sso_providers) = 1
   AND u.origin = 'single_sign_on'
   AND u.created_at >= p.created_at
   AND NOT EXISTS (SELECT 1 FROM sso_identities i WHERE i.user_id = u.id)
   AND NOT EXISTS (SELECT 1 FROM audit_log a
                    WHERE a.action = 'settings.sign_in.updated'
                      AND json_array_length(a.details, '$.providers.removed') > 0)
ON CONFLICT (user_id, provider_id) DO UPDATE SET
    unlinked_at = COALESCE(sso_link_history.unlinked_at, excluded.unlinked_at);

DELETE FROM sso_identities WHERE provider_id NOT IN (SELECT public_id FROM sso_providers);
",
    // People an administrator added for a provider set to "Only People An
    // Administrator Has Added" (`sso_invitations`): nobody is created until they
    // sign in. Each invitation names one provider with the issuer and client id it
    // had at the time, lasts 7 days and works once. The triggers delete
    // invitations when the provider's issuer, client id, email claim or who gets
    // in changes, when the provider is removed, and when any person gets the
    // invited address.
    r"
CREATE TABLE sso_invitations (
    id INTEGER PRIMARY KEY,
    public_id TEXT NOT NULL UNIQUE,
    provider_id TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    email TEXT NOT NULL,
    name TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_by_user_id INTEGER REFERENCES users (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE (provider_id, email)
) STRICT;
CREATE INDEX sso_invitations_by_email ON sso_invitations (email);
CREATE INDEX sso_invitations_by_expiry ON sso_invitations (expires_at);

CREATE TRIGGER sso_invitations_provider_changed
AFTER UPDATE OF issuer, client_id, email_claim, new_people ON sso_providers
WHEN OLD.issuer IS NOT NEW.issuer OR OLD.client_id IS NOT NEW.client_id
  OR OLD.email_claim IS NOT NEW.email_claim OR OLD.new_people IS NOT NEW.new_people
BEGIN
    DELETE FROM sso_invitations WHERE provider_id = NEW.public_id;
END;
CREATE TRIGGER sso_invitations_provider_removed AFTER DELETE ON sso_providers
BEGIN
    DELETE FROM sso_invitations WHERE provider_id = OLD.public_id;
END;
CREATE TRIGGER sso_invitations_person_created AFTER INSERT ON users
BEGIN
    DELETE FROM sso_invitations WHERE email = NEW.email;
END;
CREATE TRIGGER sso_invitations_person_renamed AFTER UPDATE OF email ON users
BEGIN
    DELETE FROM sso_invitations WHERE email = NEW.email;
END;
",
    // Provisional people and removed identities. An added person whose single
    // sign-on still needs its second step is created `provisional` and claims the
    // invitation (`claimed_by`) instead of using it up: only finishing that
    // sign-in makes them a person (the flag is cleared and the invitation
    // deleted); otherwise the clean-up deletes them and the claim is released
    // (`ON DELETE SET NULL`). Creating a provisional person does not delete the
    // invitations for the address; the person joining does.
    // `sso_removed_identities`: the (provider, issuer, client id, subject) of
    // links an administrator removed, so that "Create Automatically" does not
    // make that identity a new person; a new link of the identity (re-link, an
    // added person) or removing the provider clears it. Allowing a re-link does
    // not: only using it does.
    r"
ALTER TABLE users ADD COLUMN provisional INTEGER NOT NULL DEFAULT 0
    CHECK (provisional IN (0, 1));
ALTER TABLE sso_invitations ADD COLUMN claimed_by INTEGER REFERENCES users (id) ON DELETE SET NULL;
CREATE INDEX sso_invitations_by_claimant ON sso_invitations (claimed_by);

DROP TRIGGER sso_invitations_person_created;
CREATE TRIGGER sso_invitations_person_created AFTER INSERT ON users
WHEN NEW.provisional = 0
BEGIN
    DELETE FROM sso_invitations WHERE email = NEW.email AND claimed_by IS NULL;
END;
CREATE TRIGGER sso_invitations_person_joined AFTER UPDATE OF provisional ON users
WHEN OLD.provisional = 1 AND NEW.provisional = 0
BEGIN
    DELETE FROM sso_invitations WHERE email = NEW.email;
END;

CREATE TABLE sso_removed_identities (
    id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    subject TEXT NOT NULL,
    removed_at INTEGER NOT NULL,
    UNIQUE (provider_id, issuer, client_id, subject)
) STRICT;
CREATE INDEX sso_removed_identities_by_user ON sso_removed_identities (user_id);
CREATE TRIGGER sso_removed_identities_linked AFTER INSERT ON sso_identities
BEGIN
    DELETE FROM sso_removed_identities
     WHERE provider_id = NEW.provider_id AND issuer = NEW.issuer
       AND client_id = NEW.client_id AND subject = NEW.subject;
END;
CREATE TRIGGER sso_removed_identities_provider_removed AFTER DELETE ON sso_providers
BEGIN
    DELETE FROM sso_removed_identities WHERE provider_id = OLD.public_id;
END;
",
    r"
CREATE TABLE mail_sync_choices (
    user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    choice TEXT NOT NULL CHECK (choice IN ('every5', 'every15', 'every30', 'manual')),
    updated_at INTEGER NOT NULL
) STRICT;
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
    /// Two-step verification is on (an authenticator app is confirmed).
    pub two_step_enabled: bool,
    /// An added person whose first single sign-on still waits for its second
    /// step: they can only finish that sign-in (see [`finish_provisional`]).
    pub provisional: bool,
}

const USER_COLS: &str = "u.id, u.public_id, u.email, u.name, u.role, u.disabled, \
     u.two_step_setup_required, \
     EXISTS (SELECT 1 FROM two_step_credentials t WHERE t.user_id = u.id), u.provisional";

/// Number of columns in [`USER_COLS`]; further columns of a query start here.
const USER_COL_COUNT: usize = 9;

type UserRow = (i64, String, String, String, String, bool, bool, bool, bool);

fn user_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserRow> {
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
            |r| {
                Ok((
                    user_from_row(r)?,
                    r.get::<_, Option<String>>(USER_COL_COUNT)?,
                ))
            },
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
}

impl SecondStep {
    /// The database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Code => "code",
            Self::RecoveryCode => "recovery_code",
            Self::TrustedBrowser => "trusted_browser",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "none" => Ok(Self::None),
            "code" => Ok(Self::Code),
            "recovery_code" => Ok(Self::RecoveryCode),
            "trusted_browser" => Ok(Self::TrustedBrowser),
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
    /// Until when a "Confirm It Is You" proof made in this session holds (0: none).
    pub confirmed_until: i64,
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
    /// For Mailbox Login: the IMAP server that checked the password.
    pub verified_endpoint: Option<&'a str>,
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
/// SQLite errors.
pub fn insert_session(conn: &Connection, s: &NewSession<'_>, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at, idle_timeout,
                               expires_at, client_ip, method, second_step, public_id, label,
                               verified_endpoint)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
            s.verified_endpoint
        ],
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
/// SQLite errors.
pub fn live_session_passive(conn: &Connection, hash: &[u8], now: i64) -> Result<Option<Session>> {
    session_if_live(conn, hash, now, false)
}

fn session_if_live(
    conn: &Connection,
    hash: &[u8],
    now: i64,
    touch: bool,
) -> Result<Option<Session>> {
    let n = USER_COL_COUNT;
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, s.kind, s.last_seen_at, s.idle_timeout, s.expires_at,
                        s.method, s.second_step, s.public_id, s.confirmed_until
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2
                   AND s.last_seen_at + s.idle_timeout > ?2 AND u.disabled = 0"
            ),
            params![hash, now],
            |r| {
                Ok((
                    user_from_row(r)?,
                    r.get::<_, String>(n)?,
                    (
                        r.get::<_, i64>(n + 1)?,
                        r.get::<_, i64>(n + 2)?,
                        r.get::<_, i64>(n + 3)?,
                    ),
                    r.get::<_, String>(n + 4)?,
                    r.get::<_, String>(n + 5)?,
                    r.get::<_, Option<String>>(n + 6)?,
                    r.get::<_, i64>(n + 7)?,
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
        confirmed_until,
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
    }))
}

/// Records a "Confirm It Is You" proof in the session `hash`, valid until `until`.
///
/// # Errors
///
/// SQLite errors.
pub fn set_session_confirmed_until(conn: &Connection, hash: &[u8], until: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET confirmed_until = ?2 WHERE token_hash = ?1",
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
}

/// The live sessions of a user, newest first.
///
/// # Errors
///
/// SQLite errors.
pub fn user_sessions(conn: &Connection, user_id: i64, now: i64) -> Result<Vec<SessionListEntry>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, token_hash, kind, method, second_step, label, client_ip, created_at,
                last_seen_at
           FROM sessions
          WHERE user_id = ?1 AND expires_at > ?2 AND last_seen_at + idle_timeout > ?2
          ORDER BY created_at DESC, rowid DESC",
    )?;
    let rows = stmt
        .query_map(params![user_id, now], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|t| {
            Ok(SessionListEntry {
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
/// SQLite errors.
pub fn delete_user_session_by_id(
    conn: &Connection,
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
/// SQLite errors.
pub fn delete_other_user_sessions(conn: &Connection, user_id: i64, keep: &[u8]) -> Result<usize> {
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
/// SQLite errors.
pub fn delete_user_sessions_except_pending(
    conn: &Connection,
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
/// SQLite errors.
pub fn live_pending_hashes(
    conn: &Connection,
    hashes: &[[u8; 32]],
    now: i64,
) -> Result<std::collections::HashSet<[u8; 32]>> {
    let mut stmt = conn.prepare_cached(
        "SELECT 1 FROM pending_sign_ins WHERE token_hash = ?1 AND expires_at > ?2",
    )?;
    let mut live = std::collections::HashSet::new();
    for h in hashes {
        if stmt.exists(params![h.as_slice(), now])? {
            live.insert(*h);
        }
    }
    Ok(live)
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
/// Deletes all sessions and pending sign-ins of a user.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_user_sessions(conn: &Connection, user_id: i64) -> Result<()> {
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
/// SQLite errors.
pub fn delete_user_method_sessions(conn: &Connection, user_id: i64, method: &str) -> Result<usize> {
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

/// Whether the session `hash` still opens mail as it did: live (not expired,
/// idle or absolute), standard, its user enabled, and a WeMailIt password
/// session (`checked_by` `None`) or a Mailbox Login session checked by the IMAP
/// server `checked_by`. Does not refresh `last_seen_at`.
///
/// # Errors
///
/// SQLite errors.
pub fn session_opens_mail(
    conn: &Connection,
    hash: &[u8],
    checked_by: Option<&str>,
    now: i64,
) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
              WHERE s.token_hash = ?1 AND s.kind = 'standard' AND s.expires_at > ?2
                AND s.last_seen_at + s.idle_timeout > ?2 AND u.disabled = 0
                AND ((?3 IS NULL AND s.method = ?4)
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

/// The live, non-recovery sessions that can open mail (a WeMailIt password or
/// a Mailbox Login sign-in) of enabled people, seen at or after `since`, with
/// their user and origin: who background sync works for. Only `user`'s when
/// given.
///
/// # Errors
///
/// SQLite errors.
pub fn recent_mail_sessions(
    conn: &Connection,
    since: i64,
    now: i64,
    user: Option<i64>,
) -> Result<Vec<(User, SessionOrigin)>> {
    let n = USER_COL_COUNT;
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS}, s.method, s.verified_endpoint
           FROM sessions s JOIN users u ON u.id = s.user_id
          WHERE s.kind = 'standard' AND s.expires_at > ?1
            AND s.last_seen_at + s.idle_timeout > ?1 AND s.last_seen_at >= ?2
            AND u.disabled = 0 AND s.method IN (?3, ?4)
            AND (?5 IS NULL OR u.id = ?5)
          ORDER BY u.id"
    ))?;
    let rows = stmt
        .query_map(
            params![
                now,
                since,
                SESSION_METHOD_LOCAL,
                SESSION_METHOD_MAILBOX,
                user
            ],
            |r| {
                Ok((
                    user_from_row(r)?,
                    SessionOrigin {
                        method: r.get(n)?,
                        verified_endpoint: r.get(n + 1)?,
                    },
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(u, origin)| Ok((build_user(u)?, origin)))
        .collect()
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

/// Deletes the sessions (and pending sign-ins) of one user signed in with
/// `method` and created before `created_before`. Returns how many sessions were
/// deleted.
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
/// SQLite errors.
pub fn delete_method_sessions(
    conn: &Connection,
    method: &str,
    prefix: bool,
    keep: &[u8],
) -> Result<usize> {
    if prefix {
        conn.execute(
            "DELETE FROM pending_sign_ins WHERE substr(method, 1, length(?1)) = ?1",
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
    /// New people policy.
    pub new_people: NewPeoplePolicy,
    /// Require verified email.
    pub require_verified_email: bool,
    /// The issuer host may resolve to private addresses.
    pub private_network: bool,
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
                email_claim, admin_group, new_people, require_verified_email, private_network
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
                r.get::<_, bool>(11)?,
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
                private_network: t.11,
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
             private_network, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?14, ?13, ?13)
         ON CONFLICT (public_id) DO UPDATE SET
             position = excluded.position, provider_type = excluded.provider_type,
             button_name = excluded.button_name, issuer = excluded.issuer,
             client_id = excluded.client_id, scopes = excluded.scopes,
             email_claim = excluded.email_claim, admin_group = excluded.admin_group,
             new_people = excluded.new_people,
             require_verified_email = excluded.require_verified_email,
             private_network = excluded.private_network,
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
            p.private_network
        ],
    )?;
    Ok(())
}

/// Deletes a provider, its client secret and its identity links (they could
/// never match again; the people stay). Its permissions to re-link and link
/// history go with it (database triggers). Returns how many links were deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_provider(conn: &Connection, public_id: &str) -> Result<usize> {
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
/// SQLite errors.
pub fn sso_identity_user(conn: &Connection, id: &SsoIdentity<'_>) -> Result<Option<User>> {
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
/// SQLite errors.
pub fn sso_identity_removed(conn: &Connection, id: &SsoIdentity<'_>) -> Result<bool> {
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
/// SQLite errors.
pub fn touch_sso_identity(conn: &Connection, id: &SsoIdentity<'_>, now: i64) -> Result<()> {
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
/// SQLite errors.
#[allow(clippy::too_many_arguments)]
pub fn create_sso_user(
    conn: &Connection,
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
    conn.execute(
        "INSERT INTO users (public_id, email, name, role, two_step_setup_required, created_at,
                            updated_at, origin, provisional)
         VALUES (?1, ?2, ?3, 'user', 0, ?4, ?4, ?5, ?6)",
        params![
            new_public_id,
            email,
            name,
            now,
            ORIGIN_SINGLE_SIGN_ON,
            provisional
        ],
    )?;
    let user_id = conn.last_insert_rowid();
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
/// SQLite errors.
pub fn delete_sso_identities(conn: &Connection, provider_id: &str, now: i64) -> Result<usize> {
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, last_sign_in_at, unlinked_at)
         SELECT user_id, provider_id, last_used_at, ?2 FROM sso_identities WHERE provider_id = ?1
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             last_sign_in_at = COALESCE(excluded.last_sign_in_at, last_sign_in_at),
             unlinked_at = excluded.unlinked_at,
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
/// SQLite errors.
pub fn user_has_sso_identity(conn: &Connection, user_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_identities WHERE user_id = ?1)
             OR EXISTS (SELECT 1 FROM users WHERE id = ?1 AND origin = ?2)",
        params![user_id, ORIGIN_SINGLE_SIGN_ON],
        |r| r.get(0),
    )?)
}

/// Moves a provider's identity links from `old_issuer` to `new_issuer`, when the
/// issuer setting changed only in a way that names the same issuer (a trailing
/// `/`). Returns how many links moved.
///
/// # Errors
///
/// SQLite errors.
pub fn rename_sso_identity_issuer(
    conn: &Connection,
    provider_id: &str,
    old_issuer: &str,
    new_issuer: &str,
) -> Result<usize> {
    conn.execute(
        "UPDATE OR REPLACE sso_removed_identities SET issuer = ?3
          WHERE provider_id = ?1 AND issuer = ?2",
        params![provider_id, old_issuer, new_issuer],
    )?;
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
/// SQLite errors.
pub fn sso_identity_count(conn: &Connection, provider_id: &str) -> Result<i64> {
    // A provisional person's link is not counted: nobody has signed in with it yet.
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sso_identities i JOIN users u ON u.id = i.user_id
          WHERE i.provider_id = ?1 AND u.provisional = 0",
        params![provider_id],
        |r| r.get(0),
    )?)
}

/// Ends every single sign-on session and pending sign-in of administrators
/// (administrators may no longer use single sign-on). Returns how many sessions.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_administrator_sso_sessions(conn: &Connection) -> Result<usize> {
    let prefix = session_method_sso("");
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE substr(method, 1, length(?1)) = ?1
           AND user_id IN (SELECT id FROM users WHERE role = 'administrator')",
        params![prefix],
    )?;
    Ok(conn.execute(
        "DELETE FROM sessions WHERE substr(method, 1, length(?1)) = ?1
           AND user_id IN (SELECT id FROM users WHERE role = 'administrator')",
        params![prefix],
    )?)
}

/// Records when a provider's issuer or client id was changed by an administrator.
///
/// # Errors
///
/// SQLite errors.
pub fn mark_provider_identity_changed(
    conn: &Connection,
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
/// SQLite errors.
pub fn provider_identity_changes(
    conn: &Connection,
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
/// SQLite errors.
pub fn delete_expired_relink_allowances(conn: &Connection, now: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM sso_relink_allowances WHERE expires_at <= ?1",
        params![now],
    )?)
}

/// The people of one provider's Single Sign-On page: everyone not disabled who is
/// linked to it or may re-link to it, and everyone created by single sign-on
/// whose link to it was removed and who has no link to any provider. By name.
///
/// # Errors
///
/// SQLite errors.
pub fn sso_people(conn: &Connection, provider_id: &str, now: i64) -> Result<Vec<SsoPersonRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS},
                EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id), u.origin,
                i.created_at, i.relinked, i.last_used_at,
                h.last_sign_in_at, h.unlinked_at, h.relink_cancelled_at, h.relink_cancelled_by,
                a.created_by, a.created_at, a.expires_at
           FROM users u
           LEFT JOIN sso_identities i ON i.user_id = u.id AND i.provider_id = ?1
           LEFT JOIN sso_link_history h ON h.user_id = u.id AND h.provider_id = ?1
           LEFT JOIN sso_relink_allowances a
                  ON a.user_id = u.id AND a.provider_id = ?1 AND a.expires_at > ?2
          WHERE u.disabled = 0 AND u.provisional = 0
            AND (i.id IS NOT NULL OR a.id IS NOT NULL
                 OR (u.origin = ?3 AND h.unlinked_at IS NOT NULL
                     AND NOT EXISTS (SELECT 1 FROM sso_identities o WHERE o.user_id = u.id)))
          ORDER BY u.name COLLATE NOCASE, u.id"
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
                r.get::<_, bool>(n)?,
                r.get::<_, Option<String>>(n + 1)?,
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
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
/// SQLite errors.
pub fn relink_refused(
    conn: &Connection,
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

/// Allows `user` to re-link to `provider` once within [`RELINK_SECONDS`], under
/// the provider's current issuer and client id (replacing an earlier permission).
/// The caller has checked [`relink_refused`]. Returns the expiry.
///
/// # Errors
///
/// SQLite errors.
pub fn allow_relink(
    conn: &Connection,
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
/// SQLite errors.
pub fn cancel_relink(
    conn: &Connection,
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
/// SQLite errors.
pub fn find_relink(
    conn: &Connection,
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
            |r| Ok((user_from_row(r)?, r.get::<_, i64>(USER_COL_COUNT)?)),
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
/// SQLite or JSON errors.
pub fn relink_usable(
    conn: &Connection,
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
/// SQLite or JSON errors.
pub fn complete_relink(
    conn: &Connection,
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
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 1)",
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

/// Removes one person's link to one provider (an administrator's "Remove
/// Link"). `sso_link_history` keeps their last sign-in and when the link was
/// removed, so the person shows as not linked and can be allowed to re-link.
/// Ends their sessions and pending sign-ins through that provider. Returns
/// `None` when they have no link to it (nothing changed), otherwise how many
/// sessions ended.
///
/// # Errors
///
/// SQLite errors.
pub fn remove_sso_link(
    conn: &Connection,
    provider_id: &str,
    user_id: i64,
    now: i64,
) -> Result<Option<usize>> {
    conn.execute(
        "INSERT INTO sso_link_history (user_id, provider_id, last_sign_in_at, unlinked_at)
         SELECT user_id, provider_id, last_used_at, ?3 FROM sso_identities
          WHERE provider_id = ?1 AND user_id = ?2
         ON CONFLICT (user_id, provider_id) DO UPDATE SET
             last_sign_in_at = COALESCE(excluded.last_sign_in_at, last_sign_in_at),
             unlinked_at = excluded.unlinked_at,
             relink_cancelled_at = NULL,
             relink_cancelled_by = NULL",
        params![provider_id, user_id, now],
    )?;
    // The identity itself is remembered, so that "Create Automatically" does not
    // turn it into a new person (see `sso_identity_removed`).
    conn.execute(
        "INSERT INTO sso_removed_identities (user_id, provider_id, issuer, client_id, subject,
                                             removed_at)
         SELECT user_id, provider_id, issuer, client_id, subject, ?3 FROM sso_identities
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
/// SQLite errors.
pub fn sso_linked_people(conn: &Connection, provider_id: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT u.name, u.email FROM sso_identities i JOIN users u ON u.id = i.user_id
          WHERE i.provider_id = ?1 AND u.provisional = 0 ORDER BY u.name COLLATE NOCASE, u.id",
    )?;
    let rows = stmt
        .query_map(params![provider_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The names of the people with an unexpired permission to re-link to a
/// provider, by name.
///
/// # Errors
///
/// SQLite errors.
pub fn sso_relink_names(conn: &Connection, provider_id: &str, now: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT u.name FROM sso_relink_allowances a JOIN users u ON u.id = a.user_id
          WHERE a.provider_id = ?1 AND a.expires_at > ?2 ORDER BY u.name COLLATE NOCASE, u.id",
    )?;
    let rows = stmt
        .query_map(params![provider_id, now], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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

fn invitation_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SsoInvitation> {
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
/// SQLite errors.
pub fn delete_expired_sso_invitations(conn: &Connection, now: i64) -> Result<usize> {
    // A claimed one stays while its provisional person can still finish, up to
    // its expiry plus `CLAIM_GRACE_SECONDS`.
    Ok(conn.execute(
        "DELETE FROM sso_invitations WHERE expires_at <= ?1
            AND (claimed_by IS NULL OR expires_at <= ?1 - ?2)",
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
/// SQLite errors.
pub fn delete_orphan_provisional_people(conn: &Connection, now: i64) -> Result<usize> {
    let orphans = "SELECT id FROM users u WHERE u.provisional = 1
           AND (NOT EXISTS (SELECT 1 FROM pending_sign_ins p
                             WHERE p.user_id = u.id AND p.expires_at > ?1)
                OR NOT EXISTS (SELECT 1 FROM sso_invitations i
                                WHERE i.claimed_by = u.id AND i.expires_at > ?1 - ?2))";
    conn.execute(
        &format!("UPDATE sso_invitations SET claimed_by = NULL WHERE claimed_by IN ({orphans})"),
        params![now, CLAIM_GRACE_SECONDS],
    )?;
    Ok(conn.execute(
        &format!("DELETE FROM users WHERE id IN ({orphans})"),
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
/// SQLite errors.
pub fn finish_provisional(
    conn: &Connection,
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
                  WHERE claimed_by = ?1 AND expires_at > ?2 - ?3"
            ),
            params![user_id, now, CLAIM_GRACE_SECONDS],
            invitation_from_row,
        )
        .optional()?;
    let Some(invitation) = claimed else {
        return Ok(Err(()));
    };
    conn.execute(
        "UPDATE users SET provisional = 0 WHERE id = ?1",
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
/// SQLite errors.
pub fn has_invitation_claim(conn: &Connection, user_id: i64, now: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sso_invitations
                         WHERE claimed_by = ?1 AND expires_at > ?2 - ?3)",
        params![user_id, now, CLAIM_GRACE_SECONDS],
        |r| r.get(0),
    )?)
}

/// Deletes one provisional person (their sign-in cannot finish). Does nothing to
/// anyone who is not provisional. Returns whether one was deleted.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_provisional_person(conn: &Connection, user_id: i64) -> Result<bool> {
    conn.execute(
        "UPDATE sso_invitations SET claimed_by = NULL WHERE claimed_by = ?1
            AND ?1 IN (SELECT id FROM users WHERE provisional = 1)",
        params![user_id],
    )?;
    Ok(conn.execute(
        "DELETE FROM users WHERE id = ?1 AND provisional = 1",
        params![user_id],
    )? == 1)
}

/// A provider's unexpired invitations, and its claimed ones whatever their
/// expiry (an added person is signing in with it; cancelling it stops them), by
/// name.
///
/// # Errors
///
/// SQLite errors.
pub fn sso_invitations(
    conn: &Connection,
    provider_id: &str,
    now: i64,
) -> Result<Vec<SsoInvitation>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {INVITATION_COLS} FROM sso_invitations
          WHERE provider_id = ?1 AND (expires_at > ?2 OR claimed_by IS NOT NULL)
          ORDER BY name COLLATE NOCASE, id"
    ))?;
    let rows = stmt
        .query_map(params![provider_id, now], invitation_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
/// SQLite errors.
pub fn add_sso_invitation(
    conn: &Connection,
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
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1 AND provisional = 0)",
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
/// SQLite errors.
pub fn cancel_sso_invitation(
    conn: &Connection,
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
/// SQLite errors.
pub fn find_sso_invitation(
    conn: &Connection,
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
/// SQLite errors.
pub fn claim_sso_invitation(conn: &Connection, public_id: &str, user_id: i64) -> Result<bool> {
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

/// The background sync choice of person `user` (Settings → Mail), if they
/// made one; `None` for the default. A stored name this server does not know
/// (never written by it) reads as the default too.
///
/// # Errors
///
/// SQLite errors.
pub fn mail_sync_choice(
    conn: &Connection,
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
/// SQLite errors (also for a person who does not exist).
pub fn set_mail_sync_choice(
    conn: &Connection,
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
}

/// Maximum pending sign-ins per person; the oldest are removed beyond this.
pub const MAX_PENDING_PER_USER: i64 = 10;

/// Stores a pending sign-in, drops expired ones and keeps at most
/// [`MAX_PENDING_PER_USER`] per person.
///
/// # Errors
///
/// SQLite errors.
pub fn insert_pending_sign_in(conn: &Connection, p: &NewPendingSignIn<'_>, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "INSERT INTO pending_sign_ins (token_hash, user_id, kind, method, verified_endpoint, stage,
                                       required_for, client_ip, label, created_at, expires_at,
                                       relink_allowance_id, relink_provider_id, relink_issuer,
                                       relink_client_id, relink_subject, relink_email)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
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
        ],
    )?;
    conn.execute(
        "DELETE FROM pending_sign_ins WHERE user_id = ?1 AND token_hash NOT IN (
             SELECT token_hash FROM pending_sign_ins WHERE user_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT ?2)",
        params![p.user_id, MAX_PENDING_PER_USER],
    )?;
    Ok(())
}

/// A pending sign-in by token hash if it has not expired and its person is not
/// disabled.
///
/// # Errors
///
/// SQLite errors.
pub fn live_pending_sign_in(
    conn: &Connection,
    hash: &[u8],
    now: i64,
) -> Result<Option<PendingSignIn>> {
    let n = USER_COL_COUNT;
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS}, p.kind, p.method, p.verified_endpoint, p.stage, p.second_step,
                        p.required_for, p.codes_reason, p.client_ip, p.label, p.expires_at,
                        p.relink_allowance_id, p.relink_provider_id, p.relink_issuer,
                        p.relink_client_id, p.relink_subject, p.relink_email
                 FROM pending_sign_ins p JOIN users u ON u.id = p.user_id
                 WHERE p.token_hash = ?1 AND p.expires_at > ?2 AND u.disabled = 0"
            ),
            params![hash, now],
            |r| {
                let relink = match (
                    r.get::<_, Option<i64>>(n + 10)?,
                    r.get::<_, Option<String>>(n + 11)?,
                    r.get::<_, Option<String>>(n + 12)?,
                    r.get::<_, Option<String>>(n + 13)?,
                    r.get::<_, Option<String>>(n + 14)?,
                    r.get::<_, Option<String>>(n + 15)?,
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
                        r.get::<_, String>(n)?,
                        r.get::<_, String>(n + 1)?,
                        r.get::<_, String>(n + 3)?,
                        r.get::<_, String>(n + 4)?,
                        r.get::<_, String>(n + 8)?,
                    ],
                    [
                        r.get::<_, Option<String>>(n + 2)?,
                        r.get::<_, Option<String>>(n + 5)?,
                        r.get::<_, Option<String>>(n + 6)?,
                        r.get::<_, Option<String>>(n + 7)?,
                    ],
                    r.get::<_, i64>(n + 9)?,
                    relink,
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
    }))
}

/// Moves a pending sign-in from stage `from` to `to` (compare-and-set). Returns
/// `false` if it was not at `from` (another request moved it first) or is gone.
///
/// # Errors
///
/// SQLite errors.
pub fn advance_pending_sign_in(
    conn: &Connection,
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
/// SQLite errors.
pub fn delete_pending_sign_in(conn: &Connection, hash: &[u8]) -> Result<bool> {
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

/// The confirmed authenticator secret of a person, if two-step verification is on.
///
/// # Errors
///
/// SQLite errors, or an unknown algorithm.
pub fn two_step_credential(conn: &Connection, user_id: i64) -> Result<Option<TwoStepCredential>> {
    let row = conn
        .query_row(
            "SELECT key_id, algorithm, nonce, ciphertext, last_step, created_at, last_used_at
               FROM two_step_credentials WHERE user_id = ?1",
            params![user_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<i64>>(6)?,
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
/// SQLite errors.
pub fn put_two_step_credential(
    conn: &Connection,
    user_id: i64,
    sealed: &Sealed,
    last_step: i64,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO two_step_credentials
             (user_id, key_id, algorithm, nonce, ciphertext, last_step, created_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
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
        "UPDATE users SET two_step_setup_required = 0, two_step_reset_at = NULL,
                          two_step_reset_by = NULL, updated_at = ?2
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
/// SQLite errors.
pub fn accept_two_step_step(conn: &Connection, user_id: i64, step: i64, now: i64) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE two_step_credentials SET last_step = ?2, last_used_at = ?3
          WHERE user_id = ?1 AND last_step < ?2",
        params![user_id, step, now],
    )? == 1)
}

/// Turns two-step verification off for a person: deletes the authenticator
/// secret, an unconfirmed one, the recovery codes and the trusted browsers.
/// Returns whether it was on.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_two_step(conn: &Connection, user_id: i64) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM two_step_credentials WHERE user_id = ?1",
        params![user_id],
    )?;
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
/// SQLite errors.
pub fn put_pending_two_step_secret(
    conn: &Connection,
    user_id: i64,
    owner_hash: &[u8],
    sealed: &Sealed,
    now: i64,
    expires_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO two_step_pending_secrets
             (user_id, owner_hash, key_id, algorithm, nonce, ciphertext, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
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
/// SQLite errors, or an unknown algorithm.
pub fn pending_two_step_secret(
    conn: &Connection,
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
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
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
/// SQLite errors.
pub fn delete_pending_two_step_secret(conn: &Connection, user_id: i64) -> Result<()> {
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
/// SQLite errors.
pub fn replace_recovery_codes(
    conn: &Connection,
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
/// SQLite errors.
pub fn consume_recovery_code(conn: &Connection, user_id: i64, hash: &[u8; 32]) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1 AND code_hash = ?2",
        params![user_id, hash.as_slice()],
    )? == 1)
}

/// How many unused recovery codes a person has.
///
/// # Errors
///
/// SQLite errors.
pub fn recovery_codes_left(conn: &Connection, user_id: i64) -> Result<i64> {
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
/// SQLite errors.
pub fn insert_trusted_browser(
    conn: &Connection,
    t: &NewTrustedBrowser<'_>,
    now: i64,
) -> Result<()> {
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
             ORDER BY created_at DESC, rowid DESC LIMIT ?2)",
        params![t.user_id, MAX_TRUSTED_BROWSERS_PER_USER],
    )?;
    Ok(())
}

/// Whether `hash` is a live trusted browser of `user_id`; records its use if so.
///
/// # Errors
///
/// SQLite errors.
pub fn use_trusted_browser(conn: &Connection, hash: &[u8], user_id: i64, now: i64) -> Result<bool> {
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
/// SQLite errors.
pub fn user_trusted_browsers(
    conn: &Connection,
    user_id: i64,
    now: i64,
) -> Result<Vec<TrustedBrowserRow>> {
    let mut stmt = conn.prepare(
        "SELECT public_id, token_hash, label, created_at, expires_at, last_used_at
           FROM trusted_browsers WHERE user_id = ?1 AND expires_at > ?2
          ORDER BY created_at DESC, rowid DESC",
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
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Forgets one trusted browser of a person. Returns whether it existed.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_trusted_browser(conn: &Connection, user_id: i64, public_id: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1 AND public_id = ?2",
        params![user_id, public_id],
    )? == 1)
}

/// Forgets every trusted browser of a person. Returns how many.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_user_trusted_browsers(conn: &Connection, user_id: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM trusted_browsers WHERE user_id = ?1",
        params![user_id],
    )?)
}

/// Forgets every trusted browser of everyone. Returns how many.
///
/// # Errors
///
/// SQLite errors.
pub fn delete_all_trusted_browsers(conn: &Connection) -> Result<usize> {
    Ok(conn.execute("DELETE FROM trusted_browsers", [])?)
}

/// The administrator's two-step verification settings (the policy itself is part
/// of the Local Accounts settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoStepSettings {
    /// Ask for the code after Mailbox Login when the policy covers the person.
    pub ask_after_mailbox_login: bool,
    /// Ask for the code after single sign-on when the policy covers the person.
    pub ask_after_single_sign_on: bool,
    /// Offer "Trust This Browser For 30 Days", and honour trusted browsers.
    pub allow_trusted_browsers: bool,
}

/// The two-step verification settings.
///
/// # Errors
///
/// SQLite errors.
pub fn two_step_settings(conn: &Connection) -> Result<TwoStepSettings> {
    Ok(conn.query_row(
        "SELECT ask_after_mailbox_login, ask_after_single_sign_on, allow_trusted_browsers
           FROM two_step_settings WHERE id = 1",
        [],
        |r| {
            Ok(TwoStepSettings {
                ask_after_mailbox_login: r.get(0)?,
                ask_after_single_sign_on: r.get(1)?,
                allow_trusted_browsers: r.get(2)?,
            })
        },
    )?)
}

/// Saves the two-step verification settings.
///
/// # Errors
///
/// SQLite errors.
pub fn put_two_step_settings(conn: &Connection, s: &TwoStepSettings, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE two_step_settings SET ask_after_mailbox_login = ?1, ask_after_single_sign_on = ?2,
                allow_trusted_browsers = ?3, updated_at = ?4 WHERE id = 1",
        params![
            s.ask_after_mailbox_login,
            s.ask_after_single_sign_on,
            s.allow_trusted_browsers,
            now
        ],
    )?;
    Ok(())
}

/// Records that an administrator (or the server command) reset a person's
/// two-step verification.
///
/// # Errors
///
/// SQLite errors.
pub fn set_two_step_reset(conn: &Connection, user_id: i64, by: &str, now: i64) -> Result<()> {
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
/// SQLite errors.
pub fn two_step_people(conn: &Connection) -> Result<Vec<TwoStepPersonRow>> {
    let n = USER_COL_COUNT;
    let mut stmt = conn.prepare(&format!(
        "SELECT {USER_COLS}, EXISTS (SELECT 1 FROM password_credentials p WHERE p.user_id = u.id),
                u.origin, (SELECT created_at FROM two_step_credentials t WHERE t.user_id = u.id),
                u.two_step_reset_at, u.two_step_reset_by
           FROM users u WHERE u.disabled = 0 AND u.provisional = 0
          ORDER BY u.role = 'administrator' DESC, u.name COLLATE NOCASE, u.id"
    ))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                user_from_row(r)?,
                r.get::<_, bool>(n)?,
                r.get::<_, Option<String>>(n + 1)?,
                r.get::<_, Option<i64>>(n + 2)?,
                r.get::<_, Option<i64>>(n + 3)?,
                r.get::<_, Option<String>>(n + 4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
/// SQLite errors.
pub fn user_by_public_id(conn: &Connection, public_id: &str) -> Result<Option<User>> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {USER_COLS} FROM users u WHERE u.public_id = ?1 AND u.provisional = 0"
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
/// SQLite errors.
pub fn password_facts(conn: &Connection, user_id: i64) -> Result<(Option<i64>, Option<String>)> {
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
/// SQLite errors.
pub fn two_step_secret_key_ids(
    conn: &Connection,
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
            .collect::<rusqlite::Result<Vec<_>>>()?;
        out.extend(rows);
    }
    Ok(out)
}

/// The sealed authenticator secret of one row (see [`two_step_secret_key_ids`]).
///
/// # Errors
///
/// SQLite errors, or an unknown algorithm.
pub fn two_step_sealed(
    conn: &Connection,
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
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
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
/// SQLite errors.
pub fn reseal_two_step(
    conn: &Connection,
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

/// Opens the server database in `data_dir` for a maintenance command, next to a
/// server that may be running: never creates or migrates it (refuses unless its
/// schema is exactly this version's), and waits up to 5 seconds for the running
/// server's write lock.
///
/// # Errors
///
/// No database, another schema version, or SQLite errors.
pub fn open_existing(data_dir: &Path) -> Result<Connection> {
    let path = data_dir.join(DB_FILE_NAME);
    anyhow::ensure!(
        path.is_file(),
        "no server database at {}; check WEMAILIT_DATA_DIR",
        path.display()
    );
    let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("cannot open {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let known = i64::try_from(MIGRATIONS.len())?;
    anyhow::ensure!(
        version == known,
        "the server database has schema version {version}, this command needs {known}; \
         start this version of the server once, then run the command again"
    );
    // The audit log limits live in a temporary table on the server's own
    // connection; use the defaults here.
    let limits = AuditLimits::default();
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS audit_config (max_rows INTEGER NOT NULL, retention INTEGER);
         DELETE FROM temp.audit_config;",
    )?;
    conn.execute(
        "INSERT INTO temp.audit_config (max_rows, retention) VALUES (?1, ?2)",
        params![
            i64::from(limits.max_rows),
            i64::from(limits.retention_days) * 86_400
        ],
    )?;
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
    coalesce_audit(conn, e, target, None, now)
}

/// [`audit_coalesced`] for an event about one mail `account` of `target`: it is
/// merged only into a recent entry of the same action, target and account
/// (`details.account`), so two accounts of one person get an entry each.
///
/// # Errors
///
/// SQLite or JSON errors.
pub fn audit_coalesced_for_account(
    conn: &Connection,
    e: &NewAudit<'_>,
    target: &str,
    account: i64,
    now: i64,
) -> Result<()> {
    coalesce_audit(conn, e, target, Some(account), now)
}

fn coalesce_audit(
    conn: &Connection,
    e: &NewAudit<'_>,
    target: &str,
    account: Option<i64>,
    now: i64,
) -> Result<()> {
    let found: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, details FROM audit_log
             WHERE at >= ?1 AND action = ?2 AND actor = ?3
               AND json_extract(details, '$.target') = ?4
               AND (?5 IS NULL OR json_extract(details, '$.account') = ?5)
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
