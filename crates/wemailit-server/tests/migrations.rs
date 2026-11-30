//! Schema upgrades of the old SQLite `server.db`: a database written by an
//! earlier server migrates cleanly to the last SQLite schema
//! ([`wemailit_server::legacy_sqlite::migrate`]), keeping what it should and ending
//! what it must. The server itself keeps its data in PostgreSQL now; the import of
//! an old file (a later step) starts by bringing a copy of it to that schema. The
//! same rules in the PostgreSQL schema are checked in `tests/pg_schema.rs`.

use std::path::{Path, PathBuf};

use wemailit_server::crypto::{b64url, random_bytes};
use wemailit_server::legacy_sqlite::{self, DB_FILE_NAME, MIGRATIONS};
use wemailit_sql::rusqlite::{self, params, Connection};

/// A temporary directory removed on drop (no PostgreSQL needed here).
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "wemailit-server-migration-{}",
            b64url(&random_bytes::<9>().unwrap())
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Opens the old database in `dir`, migrates it to the last SQLite schema and
/// runs `f` on it.
fn migrated(
    dir: &TempDir,
    f: impl FnOnce(&mut Connection) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut conn = Connection::open(dir.path().join(DB_FILE_NAME))?;
    legacy_sqlite::migrate(&mut conn)?;
    f(&mut conn)
}

/// The schema of the server that added sending (before the mail-path security
/// fixes): migrations 1 to 3.
const SENDING_RELEASE_SCHEMA: usize = 3;

/// The schema before two-step verification: migrations 1 to 4.
const BEFORE_TWO_STEP_SCHEMA: usize = 4;

/// The schema before single sign-on worked: migrations 1 to 5.
const BEFORE_SSO_SCHEMA: usize = 5;

fn user_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

/// A database at schema 3 with an administrator (WeMailIt password), a person
/// created by Mailbox Login (none), a session of each kind and a stored mail
/// password migrates to the current schema: the password is kept (no record of
/// its checking server, version 0, so a change of the Mail Server deletes it),
/// the Mailbox Login session (no record of its checking server) ends, the
/// password session stays, and the person without a password is marked as
/// created by Mailbox Login.
#[test]
fn a_database_from_the_sending_release_migrates() {
    let dir = TempDir::new();
    {
        let mut conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        for (i, sql) in MIGRATIONS.iter().take(SENDING_RELEASE_SCHEMA).enumerate() {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(sql).unwrap();
            tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
                .unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(user_version(&conn), 3);
        conn.execute_batch(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
               VALUES (1, 'pub-admin', 'dana@example.com', 'Dana', 'administrator', 1, 1),
                      (2, 'pub-bea', 'bea@example.org', 'Bea', 'user', 1, 1);
             INSERT INTO password_credentials (user_id, phc, changed_at)
               VALUES (1, '$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA', 1);
             INSERT INTO mail_server (id, kind, imap, smtp, updated_at)
               VALUES (1, 'other',
                 '{\"host\":\"127.0.0.1\",\"port\":993,\"security\":\"tls\"}',
                 '{\"host\":\"127.0.0.1\",\"port\":465,\"security\":\"tls\"}', 1);",
        )
        .unwrap();
        for (hash, user, method) in [
            (&b"local-session"[..], 1, "local_accounts"),
            (&b"mailbox-session"[..], 2, "mailbox_login"),
        ] {
            conn.execute(
                "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at,
                                       idle_timeout, expires_at, method)
                 VALUES (?1, ?2, 'standard', 1, 1, 3600, 99999999999, ?3)",
                params![hash, user, method],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                       ciphertext, updated_at)
             VALUES ('user:pub-bea', 2, 7, 'imap-password', 'k1', 'aes-256-gcm', x'00', x'00', 1)",
            [],
        )
        .unwrap();
    }

    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let methods: Vec<String> = conn
            .prepare("SELECT method FROM sessions ORDER BY method")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(methods, ["local_accounts"]);
        let (endpoint, version): (Option<String>, i64) = conn.query_row(
            "SELECT verified_endpoint, version FROM mail_secrets WHERE account = 7",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((endpoint, version), (None, 0));
        let origins: Vec<Option<String>> = conn
            .prepare("SELECT origin FROM users ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(origins, [None, Some("mailbox_login".to_owned())]);
        let private: i64 =
            conn.query_row("SELECT private_network FROM mail_server", [], |r| r.get(0))?;
        assert_eq!(private, 0);
        Ok(())
    })
    .unwrap();
    // Migrating again is a no-op.
    migrated(&dir, |_| Ok(())).unwrap();
}

/// A database from before two-step verification (schema 4) migrates: sessions
/// stay, each gets its own opaque id and `second_step = none`, the
/// administrator's two-step settings start at their defaults, and nobody has
/// two-step verification on.
#[test]
fn a_database_from_before_two_step_verification_migrates() {
    let dir = TempDir::new();
    let before = BEFORE_TWO_STEP_SCHEMA;
    {
        let mut conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        for (i, sql) in MIGRATIONS.iter().take(before).enumerate() {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(sql).unwrap();
            tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
                .unwrap();
            tx.commit().unwrap();
        }
        conn.execute_batch(
            "INSERT INTO users (id, public_id, email, name, role, two_step_setup_required,
                                created_at, updated_at)
               VALUES (1, 'pub-admin', 'dana@example.com', 'Dana', 'administrator', 1, 1, 1);",
        )
        .unwrap();
        for hash in [&b"session-one"[..], &b"session-two"[..]] {
            conn.execute(
                "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at,
                                       idle_timeout, expires_at, method)
                 VALUES (?1, 1, 'standard', 1, 1, 3600, 99999999999, 'local_accounts')",
                params![hash],
            )
            .unwrap();
        }
    }
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let rows: Vec<(String, String, String, i64)> = conn
            .prepare("SELECT public_id, second_step, label, confirmed_until FROM sessions")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].0, rows[1].0);
        assert!(rows
            .iter()
            .all(|r| r.0.len() == 24 && r.1 == "none" && r.3 == 0));
        let settings: (i64, i64, i64) = conn.query_row(
            "SELECT ask_after_mailbox_login, ask_after_single_sign_on, allow_trusted_browsers
               FROM two_step_settings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(settings, (1, 0, 1));
        let on: i64 = conn.query_row("SELECT COUNT(*) FROM two_step_credentials", [], |r| {
            r.get(0)
        })?;
        assert_eq!(on, 0);
        let required: i64 =
            conn.query_row("SELECT two_step_setup_required FROM users", [], |r| {
                r.get(0)
            })?;
        assert_eq!(
            required, 1,
            "the request to set it up at first sign-in is kept"
        );
        Ok(())
    })
    .unwrap();
}

/// A database from before single sign-on worked (schema 5) migrates: stored
/// providers keep their settings, are not on a private network, and nobody has a
/// single sign-on link (people are never linked to an existing account).
#[test]
fn a_database_from_before_single_sign_on_migrates() {
    let dir = TempDir::new();
    {
        let mut conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        for (i, sql) in MIGRATIONS.iter().take(BEFORE_SSO_SCHEMA).enumerate() {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(sql).unwrap();
            tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
                .unwrap();
            tx.commit().unwrap();
        }
        conn.execute_batch(
            "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name,
                                        issuer, client_id, scopes, email_claim, new_people,
                                        require_verified_email, created_at, updated_at)
               VALUES ('p1', 'example-sso', 0, 'authentik', 'Example SSO',
                       'https://sso.example.com/', 'wemailit', '[\"openid\"]', 'email',
                       'create_automatically', 1, 1, 1);",
        )
        .unwrap();
    }
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let (slug, private): (String, i64) =
            conn.query_row("SELECT slug, private_network FROM sso_providers", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        assert_eq!((slug.as_str(), private), ("example-sso", 0));
        let links: i64 = conn.query_row("SELECT COUNT(*) FROM sso_identities", [], |r| r.get(0))?;
        assert_eq!(links, 0);
        Ok(())
    })
    .unwrap();
}

/// The schema before re-link: migrations 1 to 6.
const BEFORE_RELINK_SCHEMA: usize = 6;

/// A database from before re-link (schema 6) migrates: links are kept and marked
/// as not re-linked, providers have no recorded issuer or client id change, nobody
/// may re-link, and the new rules hold: disabling a person, linking them, or
/// changing the provider's issuer withdraws a permission to re-link.
#[test]
fn a_database_from_before_re_link_migrates() {
    let dir = TempDir::new();
    {
        let mut conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
        for (i, sql) in MIGRATIONS.iter().take(BEFORE_RELINK_SCHEMA).enumerate() {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(sql).unwrap();
            tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
                .unwrap();
            tx.commit().unwrap();
        }
        conn.execute_batch(
            "INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name,
                                        issuer, client_id, scopes, email_claim, new_people,
                                        require_verified_email, created_at, updated_at)
               VALUES ('p1', 'example-sso', 0, 'authentik', 'Example SSO',
                       'https://sso.example.com/', 'wemailit', 'openid', 'email',
                       'create_automatically', 1, 1, 1);
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
               VALUES (1, 'pub-sam', 'sam@example.net', 'Sam', 'user', 1, 1, 'single_sign_on'),
                      (2, 'pub-kim', 'kim@example.net', 'Kim', 'user', 1, 1, 'single_sign_on');
             INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                         created_at, last_used_at)
               VALUES (1, 'p1', 'https://sso.example.com/', 'wemailit', 'sub-sam', 1, 5);",
        )
        .unwrap();
    }
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let relinked: i64 =
            conn.query_row("SELECT relinked FROM sso_identities", [], |r| r.get(0))?;
        assert_eq!(relinked, 0);
        let changed: (Option<i64>, Option<i64>) = conn.query_row(
            "SELECT issuer_changed_at, client_id_changed_at FROM sso_providers",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(changed, (None, None));
        let count = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // Kim (created by single sign-on, linked nowhere, one provider) is
        // recorded as unlinked from it; Sam is linked.
        assert_eq!(
            count("SELECT COUNT(*) FROM sso_link_history WHERE user_id = 2 AND unlinked_at = 1")?,
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM sso_link_history")?, 1);

        let allow = |user: i64| {
            conn.execute(
                "INSERT OR REPLACE INTO sso_relink_allowances
                   (user_id, provider_id, issuer, client_id, created_by, created_at, expires_at)
                 VALUES (?1, 'p1', 'https://sso.example.com/', 'wemailit', 'dana@example.com',
                         1, 999999)",
                params![user],
            )
        };
        // Linking the person withdraws it.
        allow(2)?;
        conn.execute(
            "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                         created_at)
             VALUES (2, 'p1', 'https://sso.example.com/', 'wemailit', 'sub-kim', 1)",
            [],
        )?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // Disabling the person withdraws it.
        conn.execute("DELETE FROM sso_identities WHERE user_id = 2", [])?;
        allow(2)?;
        conn.execute("UPDATE users SET disabled = 1 WHERE id = 2", [])?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // A new issuer withdraws it; other provider changes do not.
        allow(1)?;
        conn.execute("UPDATE sso_providers SET button_name = 'Other'", [])?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 1);
        conn.execute(
            "UPDATE sso_providers SET issuer = 'https://new.example.com/'",
            [],
        )?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // Removing the provider removes its permissions and history; people stay.
        allow(1)?;
        conn.execute("DELETE FROM sso_providers WHERE public_id = 'p1'", [])?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        assert_eq!(count("SELECT COUNT(*) FROM users")?, 2);
        Ok(())
    })
    .unwrap();
}

/// The schema before the re-link hardening: migrations 1 to 7.
const BEFORE_RELINK_HARDENING_SCHEMA: usize = 7;

fn at_schema(dir: &TempDir, schema: usize, data: &str) {
    let mut conn = Connection::open(dir.path().join(DB_FILE_NAME)).unwrap();
    for (i, sql) in MIGRATIONS.iter().take(schema).enumerate() {
        let tx = conn.transaction().unwrap();
        tx.execute_batch(sql).unwrap();
        tx.pragma_update(None, "user_version", i64::try_from(i + 1).unwrap())
            .unwrap();
        tx.commit().unwrap();
    }
    conn.execute_batch(data).unwrap();
}

const PROVIDER_P1: &str = "INSERT INTO sso_providers (public_id, slug, position, provider_type,
        button_name, issuer, client_id, scopes, email_claim, new_people, require_verified_email,
        created_at, updated_at)
    VALUES ('p1', 'example-sso', 0, 'authentik', 'Example SSO', 'https://sso.example.com/',
            'wemailit', 'openid', 'email', 'create_automatically', 1, 10, 50);";

/// A database from before the re-link hardening (schema 7) migrates: an email
/// claim change withdraws permissions to re-link, a link to any provider
/// withdraws all of the person's permissions, removing a provider deletes its
/// links, links of providers removed earlier are deleted, pending sign-ins carry
/// no re-link, and people unlinked before link history existed are recorded only
/// where the provider is certain.
#[test]
fn a_database_from_before_the_re_link_hardening_migrates() {
    let dir = TempDir::new();
    at_schema(
        &dir,
        BEFORE_RELINK_HARDENING_SCHEMA,
        &format!(
            "{PROVIDER_P1}
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
               VALUES (1, 'pub-sam', 'sam@example.net', 'Sam', 'user', 20, 20, 'single_sign_on'),
                      (2, 'pub-kim', 'kim@example.net', 'Kim', 'user', 20, 20, 'single_sign_on'),
                      (3, 'pub-old', 'old@example.net', 'Old', 'user', 5, 5, 'single_sign_on'),
                      (4, 'pub-gone', 'gone@example.net', 'Gone', 'user', 20, 20,
                       'single_sign_on'),
                      (5, 'pub-mo', 'mo@example.net', 'Mo', 'user', 20, 20, 'mailbox_login');
             INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                         created_at)
               VALUES (1, 'p1', 'https://sso.example.com/', 'wemailit', 'sub-sam', 20),
                      (4, 'p-removed', 'https://old.example.com/', 'x', 'sub-gone', 20);
             INSERT INTO pending_sign_ins (token_hash, user_id, kind, method, stage, label,
                                           created_at, expires_at)
               VALUES (x'01', 1, 'standard', 'single_sign_on:p1', 'code', 'Firefox', 1, 99);"
        ),
    );
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let count = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
        // Only Kim: created after the provider was added, linked nowhere. Not Old
        // (created before it), not Gone (linked to a removed provider), not Mo.
        let unlinked: Vec<(i64, String, i64)> = conn
            .prepare("SELECT user_id, provider_id, unlinked_at FROM sso_link_history")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        assert_eq!(unlinked, [(2, "p1".to_owned(), 50)]);
        // The link of the removed provider is gone; Sam's stays.
        assert_eq!(
            count("SELECT COUNT(*) FROM sso_identities WHERE provider_id = 'p-removed'")?,
            0
        );
        assert_eq!(count("SELECT COUNT(*) FROM sso_identities")?, 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM pending_sign_ins WHERE relink_allowance_id IS NULL")?,
            1
        );

        let allow = |user: i64, provider: &str| {
            conn.execute(
                "INSERT OR REPLACE INTO sso_relink_allowances
                   (user_id, provider_id, issuer, client_id, created_by, created_at, expires_at)
                 VALUES (?1, ?2, 'https://sso.example.com/', 'wemailit', 'dana@example.com',
                         1, 999999)",
                params![user, provider],
            )
        };
        // An email claim change withdraws it; saving the same value does not.
        allow(2, "p1")?;
        conn.execute("UPDATE sso_providers SET email_claim = 'email'", [])?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 1);
        conn.execute(
            "UPDATE sso_providers SET email_claim = 'preferred_username'",
            [],
        )?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // A link to any provider withdraws every permission of the person.
        allow(2, "p1")?;
        allow(2, "p2")?;
        conn.execute(
            "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                         created_at)
             VALUES (2, 'p3', 'https://other.example.com/', 'c', 'sub-kim', 1)",
            [],
        )?;
        assert_eq!(count("SELECT COUNT(*) FROM sso_relink_allowances")?, 0);
        // Removing a provider deletes its links and history; the people stay.
        conn.execute("DELETE FROM sso_providers WHERE public_id = 'p1'", [])?;
        assert_eq!(
            count("SELECT COUNT(*) FROM sso_identities WHERE provider_id = 'p1'")?,
            0
        );
        assert_eq!(count("SELECT COUNT(*) FROM sso_link_history")?, 0);
        assert_eq!(count("SELECT COUNT(*) FROM users")?, 5);
        Ok(())
    })
    .unwrap();
}

/// No history is made up when the provider is not certain: with two providers,
/// or when the audit log records a provider removal.
#[test]
fn unlinked_people_are_not_assigned_to_an_uncertain_provider() {
    let second_provider = "INSERT INTO sso_providers (public_id, slug, position, provider_type,
            button_name, issuer, client_id, scopes, email_claim, new_people,
            require_verified_email, created_at, updated_at)
        VALUES ('p2', 'other', 1, 'generic', 'Other', 'https://other.example.com/', 'c',
                'openid', 'email', 'create_automatically', 1, 10, 10);";
    let removal_on_record = r#"INSERT INTO audit_log (at, actor, action, details)
        VALUES (30, 'dana@example.com', 'settings.sign_in.updated',
                '{"providers":{"added":[],"removed":["p0"]}}');"#;
    for extra in [second_provider, removal_on_record] {
        let dir = TempDir::new();
        at_schema(
            &dir,
            BEFORE_RELINK_HARDENING_SCHEMA,
            &format!(
                "{PROVIDER_P1}
                 {extra}
                 INSERT INTO users (id, public_id, email, name, role, created_at, updated_at,
                                    origin)
                   VALUES (2, 'pub-kim', 'kim@example.net', 'Kim', 'user', 20, 20,
                           'single_sign_on');"
            ),
        );
        migrated(&dir, |conn| {
            let n: i64 =
                conn.query_row("SELECT COUNT(*) FROM sso_link_history", [], |r| r.get(0))?;
            assert_eq!(n, 0, "{extra}");
            Ok(())
        })
        .unwrap();
    }
}

/// The schema before people could be added for single sign-on: migrations 1 to 8.
const BEFORE_INVITATIONS_SCHEMA: usize = 8;

/// A database from before "Add Person" (schema 8) migrates: it gets the
/// invitations table, and the triggers delete invitations when the provider's
/// issuer, client id, email claim or who gets in changes (not when the same value
/// is saved), when the provider is removed, and when someone gets the address.
/// Nobody is created or deleted.
#[test]
fn a_database_from_before_add_person_migrates() {
    let dir = TempDir::new();
    at_schema(
        &dir,
        BEFORE_INVITATIONS_SCHEMA,
        &format!(
            "{PROVIDER_P1}
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
               VALUES (1, 'pub-sam', 'sam@example.net', 'Sam', 'user', 20, 20, 'single_sign_on');"
        ),
    );
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let count = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
        assert_eq!(count("SELECT COUNT(*) FROM sso_invitations")?, 0);
        let invite = |email: &str| {
            conn.execute(
                "INSERT INTO sso_invitations (public_id, provider_id, issuer, client_id, email,
                                              name, created_by, created_by_user_id, created_at,
                                              expires_at)
                 VALUES (?1, 'p1', 'https://sso.example.com/', 'wemailit', ?1, 'Lee',
                         'dana@example.com', NULL, 1, 999999)",
                params![email],
            )
        };
        // One per address and provider.
        invite("lee@example.net")?;
        assert!(invite("lee@example.net").is_err());
        let invitations = "SELECT COUNT(*) FROM sso_invitations";
        for (change, deletes) in [
            ("UPDATE sso_providers SET button_name = 'Other'", false),
            ("UPDATE sso_providers SET email_claim = 'email'", false),
            (
                "UPDATE sso_providers SET issuer = 'https://sso.example.com'",
                true,
            ),
            ("UPDATE sso_providers SET client_id = 'other'", true),
            ("UPDATE sso_providers SET email_claim = 'upn'", true),
            (
                "UPDATE sso_providers SET new_people = 'administrator_added_only'",
                true,
            ),
        ] {
            invite("lee@example.net").ok();
            assert_eq!(count(invitations)?, 1, "{change}");
            conn.execute(change, [])?;
            assert_eq!(count(invitations)?, i64::from(!deletes), "{change}");
        }
        // Someone gets the address (created, or renamed to it).
        invite("lee@example.net").ok();
        conn.execute(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
             VALUES (2, 'pub-lee', 'lee@example.net', 'Lee', 'user', 30, 30)",
            [],
        )?;
        assert_eq!(count(invitations)?, 0);
        invite("kim@example.net")?;
        conn.execute(
            "UPDATE users SET email = 'kim@example.net' WHERE id = 1",
            [],
        )?;
        assert_eq!(count(invitations)?, 0);
        // Removing the provider deletes its invitations; people stay.
        invite("max@example.net")?;
        conn.execute("DELETE FROM sso_providers WHERE public_id = 'p1'", [])?;
        assert_eq!(count(invitations)?, 0);
        assert_eq!(count("SELECT COUNT(*) FROM users")?, 2);
        Ok(())
    })
    .unwrap();
}

/// The schema before provisional people and removed identities: migrations 1 to 9.
const BEFORE_PROVISIONAL_SCHEMA: usize = 9;

/// A database from before provisional people (schema 9) migrates: everyone is a
/// real person and invitations are unclaimed. Then a provisional person does not
/// use up the invitations for its address, deleting it releases its claim, and
/// the person joining deletes them. A removed identity is remembered until that
/// identity is linked again or its provider is removed, and goes with its person.
#[test]
fn a_database_from_before_provisional_people_migrates() {
    let dir = TempDir::new();
    at_schema(
        &dir,
        BEFORE_PROVISIONAL_SCHEMA,
        &format!(
            "{PROVIDER_P1}
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
               VALUES (1, 'pub-sam', 'sam@example.net', 'Sam', 'user', 20, 20, 'single_sign_on');
             INSERT INTO sso_invitations (public_id, provider_id, issuer, client_id, email, name,
                                          created_by, created_by_user_id, created_at, expires_at)
               VALUES ('i-old', 'p1', 'https://sso.example.com/', 'wemailit', 'old@example.net',
                       'Old', 'dana@example.com', NULL, 1, 999999);"
        ),
    );
    migrated(&dir, |conn| {
        assert_eq!(user_version(conn), i64::try_from(MIGRATIONS.len()).unwrap());
        let count = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
        assert_eq!(
            count("SELECT COUNT(*) FROM users WHERE provisional = 0")?,
            1
        );
        assert_eq!(
            count("SELECT COUNT(*) FROM sso_invitations WHERE claimed_by IS NULL")?,
            1
        );
        assert!(conn
            .execute("UPDATE users SET provisional = 2 WHERE id = 1", [])
            .is_err());
        let invite = |email: &str| {
            conn.execute(
                "INSERT INTO sso_invitations (public_id, provider_id, issuer, client_id, email,
                                              name, created_by, created_by_user_id, created_at,
                                              expires_at)
                 VALUES (?1, 'p1', 'https://sso.example.com/', 'wemailit', ?1, 'Lee',
                         'dana@example.com', NULL, 1, 999999)",
                params![email],
            )
        };
        let lee = "SELECT COUNT(*) FROM sso_invitations WHERE email = 'lee@example.net'";
        let unclaimed = "SELECT COUNT(*) FROM sso_invitations
                          WHERE email = 'lee@example.net' AND claimed_by IS NULL";
        // A provisional person for the address leaves the invitation, and claims it.
        invite("lee@example.net")?;
        conn.execute_batch(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at,
                                origin, provisional)
               VALUES (2, 'pub-lee', 'lee@example.net', 'Lee', 'user', 30, 30,
                       'single_sign_on', 1);
             UPDATE sso_invitations SET claimed_by = 2 WHERE email = 'lee@example.net';",
        )?;
        assert_eq!((count(lee)?, count(unclaimed)?), (1, 0));
        // Deleting the provisional person releases the claim; the invitation stays.
        conn.execute("DELETE FROM users WHERE id = 2", [])?;
        assert_eq!(count(unclaimed)?, 1);
        // Claimed again; the person joining (no longer provisional) uses it up.
        conn.execute_batch(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at,
                                origin, provisional)
               VALUES (3, 'pub-lee-2', 'lee@example.net', 'Lee', 'user', 30, 30,
                       'single_sign_on', 1);
             UPDATE sso_invitations SET claimed_by = 3 WHERE email = 'lee@example.net';",
        )?;
        conn.execute("UPDATE users SET provisional = 0 WHERE id = 3", [])?;
        assert_eq!(count(lee)?, 0);
        // A real person created with an address still deletes unclaimed invitations.
        invite("max@example.net")?;
        conn.execute(
            "INSERT INTO users (id, public_id, email, name, role, created_at, updated_at)
             VALUES (4, 'pub-max', 'max@example.net', 'Max', 'user', 30, 30)",
            [],
        )?;
        assert_eq!(
            count("SELECT COUNT(*) FROM sso_invitations WHERE email = 'max@example.net'")?,
            0
        );
        // Nobody real was deleted: Sam, Lee and Max.
        assert_eq!(count("SELECT COUNT(*) FROM users")?, 3);
        Ok(())
    })
    .unwrap();
}

/// Removed identities after the same migration: remembered once per identity,
/// cleared by a new link of that identity (not of another), and gone with their
/// person and with their provider.
#[test]
fn removed_identities_are_remembered_until_linked_again() {
    let dir = TempDir::new();
    at_schema(
        &dir,
        BEFORE_PROVISIONAL_SCHEMA,
        &format!(
            "{PROVIDER_P1}
             INSERT INTO users (id, public_id, email, name, role, created_at, updated_at, origin)
               VALUES (1, 'pub-sam', 'sam@example.net', 'Sam', 'user', 20, 20, 'single_sign_on'),
                      (4, 'pub-max', 'max@example.net', 'Max', 'user', 30, 30, 'single_sign_on');"
        ),
    );
    migrated(&dir, |conn| {
        let count = |sql: &str| -> rusqlite::Result<i64> { conn.query_row(sql, [], |r| r.get(0)) };
        // Removed identities: remembered, cleared by a new link of that identity.
        let removed = |user: i64, subject: &str| {
            conn.execute(
                "INSERT INTO sso_removed_identities (user_id, provider_id, issuer, client_id,
                                                     subject, removed_at)
                 VALUES (?1, 'p1', 'https://sso.example.com/', 'wemailit', ?2, 40)",
                params![user, subject],
            )
        };
        let link = |user: i64, subject: &str| {
            conn.execute(
                "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                             created_at)
                 VALUES (?1, 'p1', 'https://sso.example.com/', 'wemailit', ?2, 41)",
                params![user, subject],
            )
        };
        let remembered = "SELECT COUNT(*) FROM sso_removed_identities";
        removed(1, "sub-sam")?;
        assert!(removed(4, "sub-sam").is_err(), "one row per identity");
        link(4, "sub-other")?;
        assert_eq!(count(remembered)?, 1, "a link of another identity keeps it");
        link(1, "sub-sam")?;
        assert_eq!(count(remembered)?, 0);
        // It goes with its person, and with its provider.
        removed(4, "sub-max")?;
        conn.execute("DELETE FROM users WHERE id = 4", [])?;
        assert_eq!(count(remembered)?, 0);
        removed(1, "sub-x")?;
        conn.execute("DELETE FROM sso_providers WHERE public_id = 'p1'", [])?;
        assert_eq!(count(remembered)?, 0);
        assert_eq!(count("SELECT COUNT(*) FROM users")?, 1);
        Ok(())
    })
    .unwrap();
}
