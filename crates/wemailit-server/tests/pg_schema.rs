//! The server's PostgreSQL schema: migrations (once, idempotent, refused when
//! newer, safe when two servers start at once), the rules its triggers keep
//! (the same rules `migrations.rs` checks on the old SQLite schema), and the
//! write lock between two servers on one schema.
//!
//! These tests need the test PostgreSQL server (see docs/development.md,
//! Testing With PostgreSQL); without one they are skipped, or fail with
//! `WEMAILIT_REQUIRE_PG=1`.

use wemailit_server::store::{self, Db};
use wemailit_sql::testing::TestDb;
use wemailit_sql::Conn;

/// A fresh, migrated schema and a connection of its own to it.
fn migrated(label: &str) -> Option<(TestDb, Db, Conn)> {
    let t = TestDb::or_skip(label)?;
    let db = Db::open(&t.config()).expect("migrate");
    let conn = t.connect().expect("connect");
    Some((t, db, conn))
}

fn count(c: &Conn, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_fresh_schema_is_migrated_once_and_reopening_changes_nothing() {
    let Some((t, db, c)) = migrated("pgmigrate") else {
        return;
    };
    let migrations = i64::try_from(wemailit_server::store_pg_schema::PG_MIGRATIONS.len()).unwrap();
    assert_eq!(
        migrations, 13,
        "the baseline, People And Devices, Mailcow control, Link Mailbox, Tags, passkeys, \
         administrator password links, single sign-on administrators, Link To Me, mail for single \
          sign-on people, the single sign-on users group, shared mailboxes, and fewer confirmations"
    );
    assert_eq!(count(&c, "SELECT COUNT(*) FROM schema_version"), migrations);
    assert_eq!(
        count(&c, "SELECT MAX(version)::bigint FROM schema_version"),
        migrations
    );
    let tables = count(
        &c,
        "SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()",
    );
    assert_eq!(
        tables, 41,
        "24 baseline tables, 3 of People And Devices, 3 of Mailcow control, 1 of Link Mailbox, \
         1 of Tags, 2 of passkeys (passkeys, passkey_people), 1 of password links \
         (account_password_links), 1 of Link To Me, 2 of mail at single sign-on, 2 of \
         shared mailboxes, and schema_version"
    );
    // The one-row tables have their row.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM setup_state"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM two_step_settings"), 1);
    drop(db);
    let again = Db::open(&t.config()).unwrap();
    drop(again);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM schema_version"), migrations);
    assert!(store::schema_in_use(&t.config()).unwrap());
}

#[test]
fn a_schema_newer_than_the_server_is_refused() {
    let Some((t, db, c)) = migrated("pgnewer") else {
        return;
    };
    drop(db);
    c.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (99, 0)",
        [],
    )
    .unwrap();
    let err = Db::open(&t.config()).unwrap_err().to_string();
    assert!(err.contains("newer than this server"), "{err}");
    let err = store::open_existing(&t.config()).unwrap_err().to_string();
    assert!(err.contains("version"), "{err}");
}

#[test]
fn an_empty_schema_is_not_in_use_and_is_not_opened_by_the_command() {
    let Some(t) = TestDb::or_skip("pgempty") else {
        return;
    };
    assert!(!store::schema_in_use(&t.config()).unwrap());
    assert!(store::open_existing(&t.config()).is_err());
    let c = t.connect().unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()"
        ),
        0
    );
}

/// C2: the rule nobody saved after First Time Setup becomes Optional with the
/// update, with an audit entry; a rule an administrator saved stays.
#[test]
fn the_two_step_rule_becomes_optional_unless_somebody_saved_it() {
    const STRICT: &str = r#"{"enabled":true,"twoStepPolicy":"administrators_only"}"#;
    let everyone = STRICT.replace("administrators_only", "everyone");
    let cases = [
        ("pgoptional", STRICT, None, "optional"),
        ("pgoptdefault", r#"{"enabled":true}"#, None, "optional"),
        ("pgopteveryone", everyone.as_str(), None, "everyone"),
        // An entry of a save may be gone with the old part of the log.
        ("pgoptpruned", STRICT, None, "administrators_only"),
        ("pgoptsettings", STRICT, None, "administrators_only"),
        (
            "pgoptsaved",
            STRICT,
            Some(("settings.two_step.updated", "{}")),
            "administrators_only",
        ),
        (
            "pgoptsignin",
            STRICT,
            Some((
                "settings.sign_in.updated",
                r#"{"twoStepPolicyChanged":true}"#,
            )),
            "administrators_only",
        ),
    ];
    for (label, settings, saved, after) in cases {
        let Some(t) = TestDb::or_skip(label) else {
            return;
        };
        let c = t.connect().expect("connect");
        c.batch(
            "CREATE TABLE schema_version (version INT PRIMARY KEY, applied_at BIGINT NOT NULL)",
        )
        .unwrap();
        let before = wemailit_server::store_pg_schema::PG_MIGRATIONS.len() - 1;
        for (i, parts) in wemailit_server::store_pg_schema::PG_MIGRATIONS[..before]
            .iter()
            .enumerate()
        {
            let tx = c.write().unwrap();
            wemailit_sql::apply_migration(&tx, parts, i64::try_from(i + 1).unwrap(), 1).unwrap();
            tx.commit().unwrap();
        }
        c.execute(
            "INSERT INTO sign_in_methods (method, settings, updated_at)
             VALUES ('local_accounts', ?1, 1)",
            wemailit_sql::params![settings],
        )
        .unwrap();
        // The log reaches back to First Time Setup, except where it was pruned.
        if label != "pgoptpruned" {
            c.execute(
                "INSERT INTO audit_log (at, actor, action, details)
                 VALUES (1, 'setup', 'setup.completed', '{}')",
                [],
            )
            .unwrap();
        }
        if label == "pgoptsettings" {
            c.execute("UPDATE two_step_settings SET updated_at = 5", [])
                .unwrap();
        }
        if let Some((action, details)) = saved {
            c.execute(
                "INSERT INTO audit_log (at, actor, action, details) VALUES (1, 'x', ?1, ?2)",
                wemailit_sql::params![action, details],
            )
            .unwrap();
        }
        drop(Db::open(&t.config()).expect("the update"));
        let policy: String = c
            .query_row(
                "SELECT settings::jsonb ->> 'twoStepPolicy' FROM sign_in_methods
                 WHERE method = 'local_accounts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(policy, after, "{label}");
        let changed = i64::from(after == "optional");
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM audit_log WHERE details LIKE '%\"byUpdate\":true%'"
            ),
            changed,
            "{label}"
        );
        assert_eq!(
            count(
                &c,
                "SELECT COUNT(*) FROM two_step_settings WHERE made_optional_at IS NOT NULL"
            ),
            changed,
            "{label}"
        );
    }
}

/// Four servers starting at once on one empty schema: one migrates, the others
/// wait for its lock and find the work done.
#[test]
fn servers_starting_at_once_migrate_once() {
    let Some(t) = TestDb::or_skip("pgrace") else {
        return;
    };
    let config = t.config();
    let barrier = std::sync::Barrier::new(4);
    let results: Vec<anyhow::Result<Db>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    Db::open(&config)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for r in &results {
        assert!(r.is_ok(), "{:?}", r.as_ref().err());
    }
    drop(results);
    let c = t.connect().unwrap();
    assert_eq!(
        count(&c, "SELECT COUNT(*) FROM schema_version"),
        i64::try_from(wemailit_server::store_pg_schema::PG_MIGRATIONS.len()).unwrap()
    );
}

/// The write lock makes a second server on the same schema wait, as SQLite's
/// `BEGIN IMMEDIATE` did: a count-then-insert in one server's transaction is
/// not interleaved with the other's.
#[test]
fn the_write_lock_makes_another_server_wait() {
    let Some((t, _db, first)) = migrated("pglock") else {
        return;
    };
    let second = t.connect().unwrap();
    let tx = store::write_tx(&first).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            let tx2 = store::write_tx(&second).unwrap();
            sender.send(()).unwrap();
            tx2.commit().unwrap();
        });
        assert!(
            receiver
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the second write transaction did not wait"
        );
        tx.commit().unwrap();
        receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second write transaction never started");
    });
    // A server on another schema never waits for this one.
    let Some((_other, _db2, elsewhere)) = migrated("pglock2") else {
        return;
    };
    let tx = store::write_tx(&first).unwrap();
    let tx_other = store::write_tx(&elsewhere).unwrap();
    tx_other.commit().unwrap();
    tx.commit().unwrap();
}

/// Mailbox Login's cap on people it creates holds when two servers on one
/// schema create people at the same moment (the store function takes the
/// write lock itself, as Mailbox Login calls it).
#[test]
fn the_mailbox_login_cap_holds_across_two_servers() {
    let Some((t, a, _c)) = migrated("pgcap") else {
        return;
    };
    let b = Db::open(&t.config()).unwrap();
    let barrier = std::sync::Barrier::new(4);
    let results: Vec<bool> = std::thread::scope(|s| {
        let handles: Vec<_> = [(&a, "ann"), (&b, "bob"), (&a, "cat"), (&b, "dan")]
            .into_iter()
            .map(|(db, who)| {
                let barrier = &barrier;
                s.spawn(move || {
                    barrier.wait();
                    db.call_sync(|c| {
                        let found = store::find_or_create_mailbox_user(
                            c,
                            &format!("{who}@example.com"),
                            &format!("pub-{who}"),
                            who,
                            2,
                            1,
                        )?;
                        Ok(found.is_some())
                    })
                    .unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|r| **r).count(), 2, "{results:?}");
    let c = t.connect().unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM users"), 2);
}

const PROVIDER: &str = "INSERT INTO sso_providers (public_id, slug, position, provider_type,
        button_name, issuer, client_id, scopes, email_claim, new_people,
        require_verified_email, created_at, updated_at)
    VALUES ('p1', 'one', 0, 'generic', 'One', 'https://idp.example.com', 'c1', 'openid',
            'email', 'invited_only', TRUE, 1, 1)";

fn person(c: &Conn, public_id: &str, email: &str, provisional: bool) -> i64 {
    c.query_row(
        "INSERT INTO users (public_id, email, name, role, created_at, updated_at, provisional)
         VALUES (?1, ?2, 'P', 'user', 1, 1, ?3) RETURNING id",
        wemailit_sql::params![public_id, email, provisional],
        |r| r.get(0),
    )
    .unwrap()
}

fn invite(c: &Conn, public_id: &str, email: &str) {
    c.execute(
        "INSERT INTO sso_invitations (public_id, provider_id, issuer, client_id, email, name,
                                      created_by, created_at, expires_at)
         VALUES (?1, 'p1', 'https://idp.example.com', 'c1', ?2, 'P', 'admin', 1, 99)",
        wemailit_sql::params![public_id, email],
    )
    .unwrap();
}

fn allowance(c: &Conn, user: i64) {
    c.execute(
        "INSERT INTO sso_relink_allowances (user_id, provider_id, issuer, client_id, created_by,
                                            created_at, expires_at)
         VALUES (?1, 'p1', 'https://idp.example.com', 'c1', 'admin', 1, 99)",
        [user],
    )
    .unwrap();
}

/// Disabling a person removes their stored mail passwords, pending sign-ins,
/// trusted browsers and permissions to re-link; nothing else of theirs.
#[test]
fn disabling_a_person_removes_what_lets_them_in() {
    let Some((_t, _db, c)) = migrated("pgdisable") else {
        return;
    };
    c.batch(PROVIDER).unwrap();
    let kim = person(&c, "pub-kim", "kim@example.net", false);
    let sam = person(&c, "pub-sam", "sam@example.net", false);
    for user in [kim, sam] {
        c.execute(
            "INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                       ciphertext, updated_at)
             VALUES ('user:' || ?1::bigint, ?1, 1, 'imap', 'k', 'a', '\\x00', '\\x00', 1)",
            [user],
        )
        .unwrap();
        c.execute(
            "INSERT INTO pending_sign_ins (token_hash, user_id, kind, method, stage, label,
                                           created_at, expires_at)
             VALUES (decode(md5(?1::bigint::text), 'hex'), ?1::bigint, 'standard',
                     'local_accounts', 'code', '', 1, 99)",
            [user],
        )
        .unwrap();
        c.execute(
            "INSERT INTO trusted_browsers (token_hash, public_id, user_id, label, created_at,
                                           expires_at)
             VALUES (decode(md5(?1::bigint::text), 'hex'), 'tb-' || ?1::bigint, ?1::bigint, '',
                     1, 99)",
            [user],
        )
        .unwrap();
        allowance(&c, user);
        c.execute(
            "INSERT INTO sessions (token_hash, user_id, kind, created_at, last_seen_at,
                                   idle_timeout, expires_at)
             VALUES (decode(md5(?1::bigint::text), 'hex'), ?1::bigint, 'standard', 1, 1, 60, 99)",
            [user],
        )
        .unwrap();
    }
    // Updating something else, or re-enabling, removes nothing.
    c.execute("UPDATE users SET name = 'Kim' WHERE id = ?1", [kim])
        .unwrap();
    c.execute("UPDATE users SET disabled = FALSE WHERE id = ?1", [kim])
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM mail_secrets"), 2);
    c.execute("UPDATE users SET disabled = TRUE WHERE id = ?1", [kim])
        .unwrap();
    for table in [
        "mail_secrets",
        "pending_sign_ins",
        "trusted_browsers",
        "sso_relink_allowances",
    ] {
        assert_eq!(
            count(&c, &format!("SELECT COUNT(*) FROM {table}")),
            1,
            "{table}"
        );
        assert_eq!(
            count(
                &c,
                &format!("SELECT COUNT(*) FROM {table} WHERE user_id = {sam}")
            ),
            1,
            "{table}"
        );
    }
    // Sessions are ended by the code that disables, not by the schema.
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sessions"), 2);
}

/// Invitations: a real person with the address uses up the unclaimed ones; a
/// provisional person does not, and uses up all of them when joining; a person
/// renamed to the address uses them up too.
#[test]
fn people_use_up_invitations_for_their_address() {
    let Some((_t, _db, c)) = migrated("pginvite") else {
        return;
    };
    c.batch(PROVIDER).unwrap();
    invite(&c, "i-kim", "kim@example.net");
    person(&c, "pub-kim", "kim@example.net", false);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 0);

    invite(&c, "i-sam", "sam@example.net");
    let sam = person(&c, "pub-sam", "sam@example.net", true);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 1);
    c.execute(
        "UPDATE sso_invitations SET claimed_by = ?1 WHERE public_id = 'i-sam'",
        [sam],
    )
    .unwrap();
    // The claimed invitation stays while Sam is provisional (other changes do
    // not touch it); it goes when Sam joins.
    c.execute("UPDATE users SET name = 'Sam' WHERE id = ?1", [sam])
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 1);
    c.execute("UPDATE users SET provisional = FALSE WHERE id = ?1", [sam])
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 0);

    // Deleting a provisional claimant releases the claim; the invitation stays.
    invite(&c, "i-lee", "lee@example.net");
    let lee = person(&c, "pub-lee", "lee@example.net", true);
    c.execute(
        "UPDATE sso_invitations SET claimed_by = ?1 WHERE public_id = 'i-lee'",
        [lee],
    )
    .unwrap();
    c.execute("DELETE FROM users WHERE id = ?1", [lee]).unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM sso_invitations WHERE claimed_by IS NULL"
        ),
        1
    );
    // Renaming someone to the address uses it up.
    c.execute(
        "UPDATE users SET email = 'lee@example.net' WHERE public_id = 'pub-kim'",
        [],
    )
    .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 0);
}

/// A provider's new issuer, client id or email claim withdraws its permissions
/// to re-link and its invitations; a new "who gets in" withdraws only the
/// invitations; removing it removes everything kept for it.
#[test]
fn provider_changes_withdraw_what_was_given_under_the_old_settings() {
    let Some((_t, _db, c)) = migrated("pgprovider") else {
        return;
    };
    c.batch(PROVIDER).unwrap();
    let kim = person(&c, "pub-kim", "kim@example.net", false);
    allowance(&c, kim);
    invite(&c, "i-sam", "sam@example.net");
    c.batch("UPDATE sso_providers SET button_name = 'Renamed'")
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_relink_allowances"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 1);
    c.batch("UPDATE sso_providers SET new_people = 'create_automatically'")
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_relink_allowances"), 1);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 0);
    invite(&c, "i-sam", "sam@example.net");
    c.batch("UPDATE sso_providers SET client_id = 'c2'")
        .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_relink_allowances"), 0);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_invitations"), 0);

    // Removal (the allowance after the link: a new link withdraws allowances).
    invite(&c, "i-sam", "sam@example.net");
    c.batch(
        "INSERT INTO sso_link_history (user_id, provider_id, unlinked_at)
         SELECT id, 'p1', 1 FROM users;
         INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         SELECT id, 'p1', 'https://idp.example.com', 'c2', 'sub-kim', 1 FROM users;
         INSERT INTO sso_removed_identities (user_id, provider_id, issuer, client_id, subject,
                                             removed_at)
         SELECT id, 'p1', 'https://idp.example.com', 'c2', 'sub-old', 1 FROM users;",
    )
    .unwrap();
    allowance(&c, kim);
    for table in [
        "sso_relink_allowances",
        "sso_link_history",
        "sso_identities",
        "sso_invitations",
        "sso_removed_identities",
    ] {
        assert_eq!(
            count(&c, &format!("SELECT COUNT(*) FROM {table}")),
            1,
            "{table}"
        );
    }
    c.batch("DELETE FROM sso_providers").unwrap();
    for table in [
        "sso_relink_allowances",
        "sso_link_history",
        "sso_identities",
        "sso_invitations",
        "sso_removed_identities",
    ] {
        assert_eq!(
            count(&c, &format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(count(&c, "SELECT COUNT(*) FROM users"), 1);
}

/// Drops a schema (and ends its sessions) when it goes out of scope, for
/// schemas a test made outside [`TestDb`].
struct DropSchema<'a> {
    base: &'a wemailit_sql::PgConfig,
    name: String,
}

impl Drop for DropSchema<'_> {
    fn drop(&mut self) {
        let (base, name) = (self.base, &self.name);
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                if let Ok(c) = Conn::connect(base) {
                    let _ = c.query_map(
                        "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
                          WHERE application_name = ?1 AND pid <> pg_backend_pid()",
                        [name.as_str()],
                        |r| r.get::<Option<bool>>(0),
                    );
                    let _ = c.batch(&format!("DROP SCHEMA IF EXISTS \"{name}\" CASCADE"));
                }
            })
            .join()
        });
    }
}

/// Code review M1: the production path where the schema does not exist yet:
/// the server creates it (and nothing needs `IF NOT EXISTS` on it).
#[test]
fn a_first_start_creates_a_schema_that_does_not_exist_yet() {
    let Some(t) = TestDb::or_skip("pgfresh") else {
        return;
    };
    let fresh = format!("{}x", t.schema());
    assert!(fresh.len() <= 63);
    let _cleanup = DropSchema {
        base: t.base(),
        name: fresh.clone(),
    };
    let config = t
        .base()
        .clone()
        .with_schema(&fresh)
        .with_application_name(&fresh);
    let db = Db::open(&config).expect("first start on a missing schema");
    let n: i64 = db
        .call_sync(|c| {
            let tx = store::write_tx(c)?;
            store::audit(
                &tx,
                &store::NewAudit {
                    actor_user_id: None,
                    actor: "system",
                    action: "test.fresh",
                    client_ip: None,
                    details: serde_json::json!({}),
                },
                1,
            )?;
            tx.commit()?;
            store::audit_count(c)
        })
        .unwrap();
    assert_eq!(n, 1);
    drop(db);
    assert!(store::schema_in_use(&config).unwrap());
    // The trigger functions keep the schema as their search_path.
    let c = Conn::connect(t.base()).unwrap();
    let pinned: i64 = c
        .query_row(
            "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
              WHERE n.nspname::text = ?1
                AND p.proconfig @> ARRAY['search_path=' || ?1]",
            [fresh.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pinned, 7, "every trigger function pins its search_path");
}

/// A login role of its own on the test server, dropped (with what it owns)
/// at the end.
struct TestRole<'a> {
    base: &'a wemailit_sql::PgConfig,
    name: String,
    password: zeroize::Zeroizing<String>,
}

impl<'a> TestRole<'a> {
    fn create(t: &'a TestDb) -> Self {
        use std::hash::BuildHasher;
        // Randomly keyed hashes: a throwaway password for a loopback test role.
        let random = || std::collections::hash_map::RandomState::new().hash_one(0u8);
        let password = zeroize::Zeroizing::new(format!("pw{:016x}{:016x}", random(), random()));
        let name = format!("{}_role", t.schema());
        let c = Conn::connect(t.base()).unwrap();
        // The password is generated here, never printed; a role name and a
        // hex password need no quoting beyond the quotes.
        c.batch(&format!(
            "CREATE ROLE \"{name}\" LOGIN PASSWORD '{}'",
            password.as_str()
        ))
        .unwrap();
        Self {
            base: t.base(),
            name,
            password,
        }
    }

    /// The role's configuration for `schema` (database and host of the base).
    fn config(&self, schema: &str) -> wemailit_sql::PgConfig {
        wemailit_sql::PgConfig::new(
            self.base.host(),
            self.base.port(),
            self.base.database(),
            &self.name,
        )
        .with_sslmode(self.base.sslmode())
        .with_password(self.password.clone())
        .with_schema(schema)
        .with_application_name(schema)
    }

    fn admin(&self, sql: &str) {
        Conn::connect(self.base).unwrap().batch(sql).unwrap();
    }
}

impl Drop for TestRole<'_> {
    fn drop(&mut self) {
        let name = &self.name;
        if let Ok(c) = Conn::connect(self.base) {
            let _ = c.query_map(
                "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
                  WHERE usename::text = ?1",
                [name.as_str()],
                |r| r.get::<Option<bool>>(0),
            );
            let _ = c.batch(&format!(
                "DROP OWNED BY \"{name}\" CASCADE; DROP ROLE IF EXISTS \"{name}\""
            ));
        }
    }
}

/// Code review M1 and security review L3: a role without `CREATE` on the
/// database starts on a schema it was given; a schema (or something in it)
/// that belongs to another role, and the shared schemas, are refused.
#[test]
fn the_server_uses_only_a_schema_its_own_role_owns() {
    let Some(t) = TestDb::or_skip("pgowner") else {
        return;
    };
    let role = TestRole::create(&t);
    let own = format!("{}o", t.schema());
    let _own = DropSchema {
        base: t.base(),
        name: own.clone(),
    };
    // A schema created for the role by an administrator; the role has no
    // CREATE on the database (PUBLIC never gets it by default).
    role.admin(&format!(
        "CREATE SCHEMA \"{own}\" AUTHORIZATION \"{}\"",
        role.name
    ));
    let can_create: bool = Conn::connect(t.base())
        .unwrap()
        .query_row(
            "SELECT has_database_privilege(?1, current_database(), 'CREATE')",
            [role.name.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!can_create);
    let db = Db::open(&role.config(&own)).expect("start on the schema it owns");
    drop(db);
    // Again (the schema exists now and is in use).
    drop(Db::open(&role.config(&own)).unwrap());

    // Without CREATE on the database, a missing schema cannot be made: the
    // error is PostgreSQL's, nothing is half made.
    let missing = format!("{}m", t.schema());
    assert!(Db::open(&role.config(&missing)).is_err());

    // A schema another role owns (here the test's own, created by the test
    // user) is refused, before anything is written into it.
    let err = format!("{:#}", Db::open(&role.config(t.schema())).unwrap_err());
    assert!(err.contains("belongs to another role"), "{err}");
    let c = t.connect().unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()"
        ),
        0
    );

    // Something that another role put into the role's own schema is refused.
    role.admin(&format!("CREATE TABLE \"{own}\".planted (x INT)"));
    let err = format!("{:#}", Db::open(&role.config(&own)).unwrap_err());
    assert!(err.contains("belong to another role"), "{err}");

    // The shared schemas are never the server's.
    for shared in ["public", "information_schema"] {
        let err = format!(
            "{:#}",
            Db::open(&t.base().clone().with_schema(shared)).unwrap_err()
        );
        assert!(err.contains("shared schema"), "{shared}: {err}");
    }
}

/// Security review L1 / code review L2: `write_tx` is READ COMMITTED whatever
/// the session's default says, and fails instead of taking no lock when the
/// schema does not exist.
#[test]
fn the_write_transaction_pins_its_isolation_and_needs_its_schema() {
    let Some((_t, _db, c)) = migrated("pgwritetx") else {
        return;
    };
    c.batch("SET default_transaction_isolation = 'repeatable read'")
        .unwrap();
    let tx = store::write_tx(&c).unwrap();
    let level: String = tx
        .query_row("SHOW transaction_isolation", [], |r| r.get(0))
        .unwrap();
    assert_eq!(level, "read committed");
    tx.commit().unwrap();
    c.batch("SET search_path = no_such_schema_here").unwrap();
    let err = store::write_tx(&c).unwrap_err().to_string();
    assert!(err.contains("write lock cannot be taken"), "{err}");
    assert!(!c.in_transaction());
}

/// Security review L10 / code review L1: the audit log keeps exactly the
/// configured number of entries, also when rolled-back inserts left gaps in
/// the ids.
#[test]
fn audit_pruning_keeps_the_configured_count_across_id_gaps() {
    let Some(t) = TestDb::or_skip("pgauditgap") else {
        return;
    };
    let db = Db::open_with(
        &t.config(),
        store::AuditLimits {
            max_rows: 5,
            retention_days: 0,
        },
    )
    .unwrap();
    let entry = |action: &'static str| store::NewAudit {
        actor_user_id: None,
        actor: "system",
        action,
        client_ip: None,
        details: serde_json::json!({}),
    };
    db.call_sync(|c| {
        for _ in 0..20 {
            // A rolled-back entry burns an id.
            let tx = store::write_tx(c)?;
            store::audit(&tx, &entry("test.rolled_back"), 1)?;
            drop(tx);
            store::audit(c, &entry("test.kept"), 1)?;
        }
        Ok(())
    })
    .unwrap();
    let c = t.connect().unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM audit_log"), 5);
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'test.rolled_back'"
        ),
        0
    );
}

/// Code review (Part B, Low): pruning by count walks the newest entries
/// only when the ids' span says the cap may be passed, and then deletes
/// down to the cap less 1/64 of it, so the walk is not repeated after every
/// entry; the log never holds more than the cap, anonymous entries never
/// more than half.
#[test]
fn audit_pruning_by_count_runs_now_and_then() {
    let Some(t) = TestDb::or_skip("pgauditslack") else {
        return;
    };
    let db = Db::open_with(
        &t.config(),
        store::AuditLimits {
            max_rows: 1_000,
            retention_days: 0,
        },
    )
    .unwrap();
    let entry = |actor: &'static str| store::NewAudit {
        actor_user_id: None,
        actor,
        action: "test.entry",
        client_ip: None,
        details: serde_json::json!({}),
    };
    let c = t.connect().unwrap();
    let mut counts = Vec::new();
    for round in 0..3 {
        db.call_sync(move |c| {
            for n in 0..700 {
                let actor = if (n + round) % 2 == 0 {
                    "system"
                } else {
                    store::ANONYMOUS_ACTOR
                };
                store::audit(c, &entry(actor), 1)?;
            }
            Ok(())
        })
        .unwrap();
        let all = count(&c, "SELECT COUNT(*) FROM audit_log");
        let anonymous = count(
            &c,
            "SELECT COUNT(*) FROM audit_log WHERE actor = 'anonymous'",
        );
        assert!(all <= 1_000, "{all}");
        assert!(anonymous <= 500, "{anonymous}");
        counts.push(all);
    }
    // Past the cap, the log holds between the cap less 1/64 and the cap.
    let last = *counts.last().unwrap();
    assert!(last >= 1_000 - 1_000 / 64 - 500 / 64 - 1, "{counts:?}");
}

/// Security review A-L1: the server refuses a schema holding the mail
/// store, and a version table of something else.
#[test]
fn the_server_refuses_a_schema_that_is_not_its_own() {
    let Some(t) = TestDb::or_skip("pgservernotmine") else {
        return;
    };
    t.connect()
        .unwrap()
        .batch("CREATE TABLE message_search (id INT)")
        .unwrap();
    let err = format!("{:#}", Db::open(&t.config()).unwrap_err());
    assert!(err.contains("holds the mail store's data"), "{err}");

    let other = t.another("pgservernotmine2").unwrap();
    other
        .connect()
        .unwrap()
        .batch(
            "CREATE TABLE schema_version (version INT PRIMARY KEY, applied_at BIGINT NOT NULL);
             INSERT INTO schema_version VALUES (1, 0)",
        )
        .unwrap();
    let err = format!("{:#}", Db::open(&other.config()).unwrap_err());
    assert!(err.contains("not the server's tables"), "{err}");
}

/// Security review M1 (server side) and code review L7: the store replaces a
/// connection that is broken (a rollback that could not be confirmed), left
/// inside a transaction, or used by a call that panicked; and a new
/// connection checks the schema version again.
#[test]
fn the_store_replaces_a_connection_it_cannot_trust() {
    let Some((t, db, c)) = migrated("pgreplace") else {
        return;
    };
    let pid = |db: &Db| -> i64 {
        db.call_sync(|c| Ok(c.query_row("SELECT pg_backend_pid()", [], |r| r.get(0))?))
            .unwrap()
    };
    let first = pid(&db);
    assert_eq!(pid(&db), first, "a healthy connection is kept");

    // A ROLLBACK stopped twice: the session may still be in the transaction.
    db.call_sync(|c| {
        c.inject_rollback_faults(2);
        let tx = store::write_tx(c)?;
        assert!(tx.rollback().is_err());
        assert!(c.is_broken());
        Ok(())
    })
    .unwrap();
    let second = pid(&db);
    assert_ne!(second, first);

    // A transaction left open (a forgotten Tx).
    db.call_sync(|c| {
        std::mem::forget(store::write_tx(c)?);
        Ok(())
    })
    .unwrap();
    let third = pid(&db);
    assert_ne!(third, second);

    // A call that panicked inside a transaction.
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        db.call_sync(|c| -> anyhow::Result<()> {
            let _tx = store::write_tx(c)?;
            panic!("inside a transaction");
        })
    }));
    assert!(panicked.is_err());
    let fourth = pid(&db);
    assert_ne!(fourth, third);
    // The write lock is free (the panicked transaction's session is gone).
    let other = t.connect().unwrap();
    store::write_tx(&other).unwrap().commit().unwrap();

    // A newer server migrated the schema meanwhile: a new connection says so.
    c.execute(
        "INSERT INTO schema_version (version, applied_at) VALUES (99, 0)",
        [],
    )
    .unwrap();
    db.forget_connection();
    let err = format!("{:#}", db.call_sync(|_| Ok(())).unwrap_err());
    assert!(err.contains("schema version 99"), "{err}");
    c.execute("DELETE FROM schema_version WHERE version = 99", [])
        .unwrap();
    // Within the back-off after a failed connect, calls fail at once.
    let err = db.call_sync(|_| Ok(())).unwrap_err();
    assert_eq!(
        err.downcast_ref::<store::DatabaseUnavailable>(),
        Some(&store::DatabaseUnavailable::Unreachable),
        "{err:#}"
    );
    std::thread::sleep(store::CONNECT_BACKOFF + std::time::Duration::from_millis(200));
    pid(&db);
}

/// Code review L7: a connection the database ended while it sat unused (a
/// restart) is noticed before the next call uses it, so that call works.
#[test]
fn a_connection_ended_while_idle_is_replaced_before_use() {
    let Some((t, db, _c)) = migrated("pgidle") else {
        return;
    };
    let before: i64 = db
        .call_sync(|c| Ok(c.query_row("SELECT pg_backend_pid()", [], |r| r.get(0))?))
        .unwrap();
    let admin = t.connect().unwrap();
    let killed: bool = admin
        .query_row("SELECT pg_terminate_backend(?1, 30000)", [before], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(killed);
    std::thread::sleep(std::time::Duration::from_secs(11));
    let after: i64 = db
        .call_sync(|c| Ok(c.query_row("SELECT pg_backend_pid()", [], |r| r.get(0))?))
        .expect("the first call after the restart works");
    assert_ne!(after, before);
}

/// Code review M2: callers wait for the connection as futures, at most
/// `CALL_WAIT`, then fail as busy. Real time: Tokio does not advance a paused
/// clock while a blocking task runs, and the holder is one.
#[tokio::test]
async fn a_call_waits_for_its_turn_at_most_call_wait() {
    let Some(t) = TestDb::or_skip("pgwait") else {
        return;
    };
    // Db::open connects on a thread of its own (this is a runtime thread).
    let db = Db::open(&t.config()).unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = {
        let db = db.clone();
        tokio::spawn(async move {
            db.call(move |_| {
                let _ = released.recv();
                Ok(())
            })
            .await
        })
    };
    // Let the holder take the connection (a call that gets in first is fine).
    tokio::task::yield_now().await;
    let started = std::time::Instant::now();
    let err = loop {
        if let Err(e) = db.call(|_| Ok(())).await {
            break e;
        }
        tokio::task::yield_now().await;
    };
    let waited = started.elapsed();
    assert!(
        waited + std::time::Duration::from_millis(100) >= store::CALL_WAIT,
        "{waited:?}"
    );
    assert!(waited < store::CALL_WAIT * 2, "{waited:?}");
    assert_eq!(
        err.downcast_ref::<store::DatabaseUnavailable>(),
        Some(&store::DatabaseUnavailable::Busy),
        "{err:#}"
    );
    release.send(()).unwrap();
    holder.await.unwrap().unwrap();
    db.call(|_| Ok(())).await.unwrap();
}

/// A new link withdraws the person's permissions to re-link and clears that
/// identity's removal record (only that one).
#[test]
fn a_new_link_clears_allowances_and_the_removal_record() {
    let Some((_t, _db, c)) = migrated("pglink") else {
        return;
    };
    c.batch(PROVIDER).unwrap();
    let kim = person(&c, "pub-kim", "kim@example.net", false);
    allowance(&c, kim);
    c.execute(
        "INSERT INTO sso_removed_identities (user_id, provider_id, issuer, client_id, subject,
                                             removed_at)
         VALUES (?1, 'p1', 'https://idp.example.com', 'c1', 'sub-kim', 1),
                (?1, 'p1', 'https://idp.example.com', 'c1', 'sub-other', 1)",
        [kim],
    )
    .unwrap();
    c.execute(
        "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject, created_at)
         VALUES (?1, 'p1', 'https://idp.example.com', 'c1', 'sub-kim', 1)",
        [kim],
    )
    .unwrap();
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_relink_allowances"), 0);
    assert_eq!(count(&c, "SELECT COUNT(*) FROM sso_removed_identities"), 1);
    assert_eq!(
        count(
            &c,
            "SELECT COUNT(*) FROM sso_removed_identities WHERE subject = 'sub-other'"
        ),
        1
    );
}

/// Every value the code can store in a column with a CHECK list of migrations
/// 2 and 3 is allowed by it (a value added to an enum but not to its list
/// would fail only when it is first stored).
#[test]
fn every_value_the_code_stores_is_allowed_by_its_check_list() {
    use wemailit_server::mailcow::client::KeyRefusal;
    use wemailit_server::mailcow::store::{KeyAccess, Withdrawal};
    use wemailit_server::mailcow_control::MailcowFailure;
    use wemailit_server::store::people::{LinkKind, LinkState, MailcowSignIn};
    let Some((_t, _db, c)) = migrated("pgchecks") else {
        return;
    };
    let user = person(&c, "u1", "u1@example.com", false);
    c.execute("INSERT INTO person_states (user_id) VALUES (?1)", [user])
        .unwrap();
    for v in MailcowSignIn::ALL {
        c.execute(
            "UPDATE person_states SET mailcow_sign_in = ?1 WHERE user_id = ?2",
            wemailit_sql::params![v.as_str(), user],
        )
        .unwrap_or_else(|e| panic!("mailcow_sign_in {}: {e}", v.as_str()));
    }
    for v in MailcowFailure::ALL {
        c.execute(
            "UPDATE person_states SET mailcow_failure = ?1 WHERE user_id = ?2",
            wemailit_sql::params![v.as_str(), user],
        )
        .unwrap_or_else(|e| panic!("mailcow_failure {}: {e}", v.as_str()));
    }
    c.execute(
        "INSERT INTO mailcow_control (id, address, key_access, key_saved_at, key_tested_at, updated_at)
         VALUES (1, 'https://mail.example.com', 'read_only', 1, 1, 1)",
        [],
    )
    .unwrap();
    for v in KeyAccess::ALL {
        c.execute("UPDATE mailcow_control SET key_access = ?1", [v.as_str()])
            .unwrap_or_else(|e| panic!("key_access {}: {e}", v.as_str()));
    }
    for v in KeyRefusal::ALL {
        c.execute(
            "UPDATE mailcow_control SET key_refused_at = 1, key_refused_reason = ?1",
            [v.as_str()],
        )
        .unwrap_or_else(|e| panic!("key_refused_reason {}: {e}", v.as_str()));
    }
    c.execute(
        "INSERT INTO mailcow_password_links (token_hash, mailbox, created_by, created_at,
                                             expires_at, blocked_sign_in)
         VALUES (decode('01', 'hex'), 'u1@example.com', 'admin', 1, 99, FALSE)",
        [],
    )
    .unwrap();
    for v in Withdrawal::ALL {
        c.execute(
            "UPDATE mailcow_password_links SET withdrawn_at = 1, withdrawn_reason = ?1",
            [v.as_str()],
        )
        .unwrap_or_else(|e| panic!("withdrawn_reason {}: {e}", v.as_str()));
    }
    let device: i64 = c
        .query_row(
            "INSERT INTO devices (public_id, user_id, token_hash, name, platform, app_version,
                                  linked_at)
             VALUES ('d1', ?1, decode('02', 'hex'), 'D', 'windows', '1', 1) RETURNING id",
            [user],
            |r| r.get(0),
        )
        .unwrap();
    for (i, kind) in LinkKind::ALL.into_iter().enumerate() {
        let device = (kind == LinkKind::SignIn).then_some(device);
        c.execute(
            "INSERT INTO device_link_requests (public_id, poll_hash, kind, device_id, name,
                                               platform, app_version, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, 'D', 'windows', '1', 1, 99)",
            wemailit_sql::params![
                format!("r{i}"),
                vec![u8::try_from(i).unwrap()],
                kind.as_str(),
                device
            ],
        )
        .unwrap_or_else(|e| panic!("kind {}: {e}", kind.as_str()));
    }
    for v in LinkState::ALL {
        c.execute("UPDATE device_link_requests SET state = ?1", [v.as_str()])
            .unwrap_or_else(|e| panic!("state {}: {e}", v.as_str()));
    }
    // Tags on mail: every colour, and the longest name and keyword.
    c.execute(
        "INSERT INTO mail_tags (public_id, user_id, name, color, keyword, created_at, updated_at)
         VALUES ('t1', ?1, ?2, 'cyan', ?3, 1, 1)",
        wemailit_sql::params![
            user,
            "é".repeat(wemailit_core::tags::MAX_TAG_NAME_CHARS),
            "k".repeat(wemailit_core::tags::MAX_KEYWORD_BYTES)
        ],
    )
    .unwrap();
    for v in wemailit_core::tags::TagColor::ALL {
        c.execute("UPDATE mail_tags SET color = ?1", [v.as_str()])
            .unwrap_or_else(|e| panic!("tag color {}: {e}", v.as_str()));
    }
}

/// Reset WeMailIt Password (migration 7): every reason the code stores for a
/// withdrawn link is allowed, only a 32-byte hash is, and a stopped password
/// is stored with who stopped it.
#[test]
fn every_password_link_value_the_code_stores_is_allowed() {
    let Some((_t, _db, c)) = migrated("pglinkchecks") else {
        return;
    };
    let user = person(&c, "u1", "u1@example.com", false);
    c.execute(
        "INSERT INTO account_password_links (token_hash, user_id, created_by, created_at,
                                             expires_at, stopped_password, from_recovery)
         VALUES (?1, ?2, 'admin', 1, 99, TRUE, FALSE)",
        wemailit_sql::params![vec![7u8; 32], user],
    )
    .unwrap();
    for v in wemailit_server::store::password_links::Withdrawal::ALL {
        c.execute(
            "UPDATE account_password_links SET withdrawn_at = 1, withdrawn_by = 'admin',
                                               withdrawn_reason = ?1",
            [v.as_str()],
        )
        .unwrap_or_else(|e| panic!("password link withdrawn_reason {}: {e}", v.as_str()));
    }
    assert!(c
        .execute(
            "INSERT INTO account_password_links (token_hash, user_id, created_by, created_at,
                                                 expires_at, stopped_password, from_recovery)
             VALUES (?1, ?2, 'admin', 1, 99, TRUE, FALSE)",
            wemailit_sql::params![vec![8u8; 16], user],
        )
        .is_err());
    c.execute(
        "INSERT INTO password_credentials (user_id, phc, changed_at, stopped_at, stopped_by)
         VALUES (?1, 'x', 1, 1, 'admin')",
        [user],
    )
    .unwrap();
    // Stopped without saying who (or the other way round) is refused.
    assert!(c
        .execute(
            "UPDATE password_credentials SET stopped_by = NULL WHERE user_id = ?1",
            [user],
        )
        .is_err());
}
