//! Schema upgrades of `server.db`: a database written by an earlier server opens
//! and migrates cleanly, keeping what it should and ending what it must.

mod common;

use common::TempDir;
use rusqlite::{params, Connection};
use wemailit_server::store::{Db, DB_FILE_NAME, MIGRATIONS};

/// The schema of the server that added sending (before the mail-path security
/// fixes): migrations 1 to 3.
const SENDING_RELEASE_SCHEMA: usize = 3;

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
