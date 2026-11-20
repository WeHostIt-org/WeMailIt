//! Schema upgrades of `server.db`: a database written by an earlier server opens
//! and migrates cleanly, keeping what it should and ending what it must.

mod common;

use common::TempDir;
use rusqlite::{params, Connection};
use wemailit_server::store::{Db, DB_FILE_NAME, MIGRATIONS};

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

    let db = Db::open(dir.path()).unwrap();
    db.call_sync(|conn| {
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
    drop(db);
    // Opening again is a no-op.
    Db::open(dir.path()).unwrap();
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
    let db = Db::open(dir.path()).unwrap();
    db.call_sync(|conn| {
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
    let db = Db::open(dir.path()).unwrap();
    db.call_sync(|conn| {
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
    let db = Db::open(dir.path()).unwrap();
    db.call_sync(|conn| {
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
        assert_eq!(count("SELECT COUNT(*) FROM sso_link_history")?, 0);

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
