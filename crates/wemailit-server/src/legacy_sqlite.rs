//! The SQLite schema of the old server database (`<data dir>/server.db`),
//! kept only to read such a file: the server keeps its own data in
//! PostgreSQL now (see [`crate::store`]). The import of an old file
//! ([`crate::import::server`]) brings a copy of it to the last SQLite version
//! with [`migrate`] before copying its rows.
//!
//! Never change an entry: these are the migrations old servers ran.

use anyhow::{Context, Result};
use wemailit_sql::rusqlite::Connection;

use crate::import::sqlite;

/// File name of the old server database inside the data directory.
pub const DB_FILE_NAME: &str = "server.db";

/// Versioned SQLite schema migrations. Entry `i` upgrades `user_version` `i`
/// to `i + 1`.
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

/// Checks an old file's schema version: 0 (a file made but never set up) up
/// to the last one this build knows. Returns it as a count of migrations.
///
/// # Errors
///
/// A file newer than this build knows (or with a negative version).
pub fn check_version(version: i64) -> Result<usize> {
    let known = i64::try_from(MIGRATIONS.len())?;
    anyhow::ensure!(
        (0..=known).contains(&version),
        "the old server database has schema version {version}, newer than this server \
         ({known}); upgrade WeMailIt"
    );
    Ok(usize::try_from(version)?)
}

/// The schema an old server made at `version`: the first `version`
/// migrations run on an empty in-memory database (as the old server ran
/// them), read back from `sqlite_master`. The import compares an old file
/// with it before anything in the file runs
/// ([`crate::import::check_structure`]).
///
/// # Errors
///
/// A version this build does not know, or SQLite errors.
pub fn schema_at(version: i64) -> Result<Vec<crate::import::SchemaEntry>> {
    let count = check_version(version)?;
    let mut conn = Connection::open_in_memory().map_err(sqlite)?;
    run(&mut conn, 0, count)?;
    crate::import::schema_of(&conn)
}

/// Brings an old server database (a copy: this writes to it) to the last
/// SQLite version, as the old server did at start, with foreign keys on.
///
/// SQLite errors are rendered by [`crate::import::sqlite`]: a class and the
/// result code, never SQLite's own text, which can quote the file's schema.
///
/// # Errors
///
/// SQLite errors, or a file newer than this build knows (or with a negative
/// version).
pub fn migrate(conn: &mut Connection) -> Result<()> {
    let from = check_version(user_version(conn)?)?;
    run(conn, from, MIGRATIONS.len())
}

/// Runs migrations `from..to` (one transaction each), foreign keys on.
fn run(conn: &mut Connection, from: usize, to: usize) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(sqlite)?;
    for (i, sql) in MIGRATIONS.iter().enumerate().take(to).skip(from) {
        let tx = conn.transaction().map_err(sqlite)?;
        tx.execute_batch(sql)
            .map_err(sqlite)
            .with_context(|| format!("migration {} of the old database failed", i + 1))?;
        tx.pragma_update(None, "user_version", i64::try_from(i + 1)?)
            .map_err(sqlite)?;
        tx.commit().map_err(sqlite)?;
    }
    Ok(())
}

/// The schema version of an old server database (`PRAGMA user_version`).
///
/// # Errors
///
/// SQLite errors.
pub fn user_version(conn: &Connection) -> Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sqlite)
}
