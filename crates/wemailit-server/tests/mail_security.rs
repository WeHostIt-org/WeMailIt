//! Regression tests for the security review of the multi-user mail path: who a
//! Mailbox Login session may read, what counts as a guess, reserved throttles,
//! limits on checks and on people created, and stored-password deletion races.
//! Against the engine's fake IMAP server over TLS (see `common/mailfake.rs`).

mod common;

use std::collections::HashMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};
use wemailit_core::testing::FakeImap;
use wemailit_core::TestHooks;
use wemailit_server::api::{routes, Access};
use wemailit_server::mail::MailOptions;
use wemailit_server::throttle::Policies;

/// The password an attacker set for Bea on a mail server they control.
const ATTACKER_PASSWORD: &str = "Attacker-Chosen-Password-77";

/// Signs in with Mailbox Login and syncs every account; returns the client.
async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        let id = a["id"].as_str().unwrap();
        let r = c
            .send(
                Method::POST,
                &format!("/api/v1/mail/accounts/{id}/sync"),
                None,
                &[],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    c
}

/// Account, INBOX folder, first conversation and its first message.
async fn ids_of(c: &mut Client<'_>) -> HashMap<&'static str, String> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
    HashMap::from([
        ("accountId", account),
        ("folderId", inbox),
        ("conversationId", conversation),
        ("messageId", message),
    ])
}

fn fill(path: &str, ids: &HashMap<&'static str, String>) -> String {
    let mut out = String::from("/api/v1");
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').unwrap() + open;
        out.push_str(&ids[&rest[open + 1..close]]);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Every mail route that takes an id answers 404 for `ids`.
async fn none_reachable(c: &mut Client<'_>, s: &TestServer, ids: &HashMap<&'static str, String>) {
    let (_, table) = routes(&s.state);
    let mut checked = 0;
    for r in table
        .iter()
        .filter(|r| r.access == Access::Mail && r.path.contains('{'))
    {
        let res = c
            .send(r.method.clone(), &fill(r.path, ids), None, &[])
            .await;
        assert_eq!(
            res.status,
            StatusCode::NOT_FOUND,
            "{} {}: {}",
            r.method,
            r.path,
            res.body
        );
        checked += 1;
    }
    assert!(checked > 0);
}

/// Two fake IMAP servers: the real Mail Server, where Bea has her mailbox and a
/// message, and one the attacker controls, where Bea's address has the attacker's
/// password. The server trusts both certificates and its Mail Server is the first.
async fn real_and_attacker_servers(policies: Option<Policies>) -> (FakeImap, FakeImap, TestServer) {
    let real = FakeImap::start().await;
    real.add_user(BEA, BEA_PASSWORD);
    real.add_message(
        "INBOX",
        "<private@example.org>",
        "Private Matter",
        "Only Bea should read this.",
    );
    let attacker = FakeImap::start().await;
    attacker.add_user(BEA, ATTACKER_PASSWORD);
    let hooks = TestHooks::trust_roots(&[
        real.certificate_der().to_vec(),
        attacker.certificate_der().to_vec(),
    ])
    .unwrap();
    let mut b = TestServer::builder().mail(MailOptions {
        test_hooks: hooks,
        ..MailOptions::default()
    });
    if let Some(p) = policies {
        b = b.throttle(p);
    }
    let s = b.build();
    s.set_up().await;
    mailfake::point_mail_server(&s, real.port()).await;
    (real, attacker, s)
}

/// A sign-in settings body with `mailbox` as Mailbox Login and the rest as now.
#[allow(clippy::needless_pass_by_value)] // callers build the values in place
fn sign_in_body(current: &Value, local: Value, mailbox: Value) -> Value {
    let providers: Vec<Value> = current["singleSignOn"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            json!({ "id": p["id"], "type": p["type"], "buttonName": p["buttonName"],
                    "issuer": p["issuer"], "clientId": p["clientId"] })
        })
        .collect();
    json!({
        "localAccounts": local,
        "mailboxLogin": mailbox,
        "singleSignOn": { "enabled": current["singleSignOn"]["enabled"], "providers": providers }
    })
}

fn custom_imap(port: u16) -> Value {
    json!({ "enabled": true, "server": "custom",
            "customImap": { "host": "127.0.0.1", "port": port, "security": "tls" },
            "allowedDomains": ["example.com", "example.org"] })
}

async fn audit_entries(s: &TestServer, action: &str) -> Vec<Value> {
    let mut a = s.client();
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    let log = a.get("/api/v1/admin/audit-log?limit=100").await.json();
    log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == action)
        .cloned()
        .collect()
}

async fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.state
        .db()
        .call(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .await
        .unwrap()
}

/// Finding 1, administrator: pointing Mailbox Login at a server the administrator
/// controls does not open Bea's existing mail. Changing the verifying server ends
/// every Mailbox Login session and deletes the passwords checked by the old one,
/// audited with counts.
#[tokio::test]
async fn a_custom_verifier_does_not_open_existing_mail() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 1);

    let mut admin = s.client();
    admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(attacker.port()),
    );
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Bea's session ended and her stored password is gone.
    assert_eq!(
        bea.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 0);
    // Newest first (the earlier one is from pointing the Mail Server at setup).
    let entries = audit_entries(&s, "mail.trust_withdrawn").await;
    assert_eq!(entries[0]["details"]["verifierChanged"], true);
    assert_eq!(entries[0]["details"]["mailServerChanged"], false);
    assert_eq!(entries[0]["details"]["mailboxSessionsEnded"], 1);
    assert_eq!(entries[0]["details"]["mailPasswordsDeleted"], 1);

    // The administrator signs in as Bea through their own server: no mail.
    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(atk.get("/api/v1/mail/accounts").await.body, "[]");
    none_reachable(&mut atk, &s, &bea_ids).await;
}

/// Finding 1, Mail Server re-point: the administrator points the Mail Server at
/// their own server; the Mailbox Login session verified there gets only mail from
/// there, never the mail cached from the old Mail Server.
#[tokio::test]
async fn re_pointing_the_mail_server_does_not_open_existing_mail() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;

    mailfake::point_mail_server(&s, attacker.port()).await;
    assert_eq!(
        bea.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 0);
    let entries = audit_entries(&s, "mail.trust_withdrawn").await;
    let last = entries.first().unwrap();
    assert_eq!(last["details"]["mailServerChanged"], true);
    assert_eq!(last["details"]["mailPasswordsDeleted"], 1);

    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = atk.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        assert_ne!(
            a["id"].as_str().unwrap(),
            bea_ids["accountId"],
            "{accounts}"
        );
    }
    none_reachable(&mut atk, &s, &bea_ids).await;
}

/// Finding 1, recovery: a recovery session cannot change Mailbox Login (except
/// turning it off) or the Mail Server, but can still repair local sign-in.
#[tokio::test]
async fn recovery_cannot_change_whose_mail_is_opened() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;

    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let si = rec.get("/api/v1/admin/settings/sign-in").await.json();

    // Mailbox Login re-pointed: refused.
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(attacker.port()),
    );
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden")
    );
    // The Mail Server re-pointed or removed: refused.
    let r = rec
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other",
                "imap": { "host": "127.0.0.1", "port": attacker.port(), "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": attacker.port(), "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = rec.delete("/api/v1/admin/settings/mail-server").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Nothing changed: Bea still reads her mail; the attacker's password fails.
    assert_eq!(
        bea.get(&fill("/mail/conversations/{conversationId}", &bea_ids))
            .await
            .status,
        StatusCode::OK
    );
    let r = s.client().login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Local sign-in can still be repaired, and Mailbox Login turned off.
    let mut local = si["localAccounts"].clone();
    local["selfRegistration"] = json!(true);
    let body = sign_in_body(&si, local, si["mailboxLogin"].clone());
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut off = si["mailboxLogin"].clone();
    off["enabled"] = json!(false);
    let body = sign_in_body(&si, si["localAccounts"].clone(), off);
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Finding 2: a check that times out after the password was sent counts as a
/// guess; one that fails before (nothing listening) does not.
#[tokio::test]
async fn a_timeout_after_the_password_was_sent_counts() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(MailOptions {
            verify_timeout: Duration::from_secs(1),
            ..mailfake::options(&fake)
        })
        .throttle(policies)
        .build();
    s.set_up().await;

    // Nothing listening: not a guess, however often.
    mailfake::point_mail_server(&s, mailfake::closed_port()).await;
    let mut c = s.client();
    for _ in 0..3 {
        assert_eq!(
            c.login_mailbox(ADA, "Guess-Number-One").await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    // The server takes the password and never answers: a guess.
    mailfake::point_mail_server(&s, fake.port()).await;
    let (_reached, release) = fake.hold("AUTHENTICATE");
    let r = c.login_mailbox(ADA, "Guess-Number-Two").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let offered = fake.passwords_offered().len();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(fake.passwords_offered().len(), offered);
    release.notify_one();
}

/// Finding 3: the pair lock is reserved when an attempt starts, so a second
/// attempt while the first is still being checked is refused without contact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_mailbox_attempts_cannot_exceed_the_pair_lock() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let (reached, release) = fake.hold("AUTHENTICATE");
    let mut first = s.client();
    let mut second = s.client();
    let a = first.login_mailbox(ADA, "Guess-In-Flight");
    let b = async {
        reached.notified().await;
        let r = second.login_mailbox(ADA, ADA_PASSWORD).await;
        release.notify_one();
        r
    };
    let (a, b) = tokio::join!(a, b);
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    assert_eq!(b.status, StatusCode::TOO_MANY_REQUESTS, "{}", b.body);
    assert!(!fake.passwords_offered().iter().any(|p| p == ADA_PASSWORD));
}

/// Finding 3, local sign-in: parallel wrong passwords get one check, not four.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_local_attempts_cannot_exceed_the_pair_lock() {
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder().throttle(policies).build();
    s.set_up().await;
    s.add_user("carl@example.com", USER_PASSWORD).await;
    let (mut c1, mut c2, mut c3, mut c4) = (s.client(), s.client(), s.client(), s.client());
    let (r1, r2, r3, r4) = tokio::join!(
        c1.login("carl@example.com", "Wrong-Password-One"),
        c2.login("carl@example.com", "Wrong-Password-Two"),
        c3.login("carl@example.com", "Wrong-Password-Three"),
        c4.login("carl@example.com", "Wrong-Password-Four"),
    );
    let statuses = [r1.status, r2.status, r3.status, r4.status];
    let checked = statuses
        .iter()
        .filter(|s| **s == StatusCode::UNAUTHORIZED)
        .count();
    let refused = statuses
        .iter()
        .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((checked, refused), (1, 3), "{statuses:?}");
}

/// Finding 5: a mail server that is unavailable (`NO [UNAVAILABLE]`) is not a
/// rejected password and does not count.
#[tokio::test]
async fn an_unavailable_mail_server_is_not_a_guess() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    fake.set_login_reply(Some("NO [UNAVAILABLE] Try again later"));
    let mut c = s.client();
    for _ in 0..3 {
        let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
        assert_eq!(r.code(), "invalid_credentials");
    }
    fake.set_login_reply(None);
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Recorded (repeats are coalesced into one entry).
    let entries = audit_entries(&s, "auth.mailbox_check_unavailable").await;
    assert_ne!(entries.len(), 0);
}

/// Finding 6: one client address cannot queue more checks than its share.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_client_cannot_queue_more_checks_than_its_share() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    let s = TestServer::builder()
        .mail(MailOptions {
            verify_per_client: 1,
            ..mailfake::options(&fake)
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let (reached, release) = fake.hold("AUTHENTICATE");
    let mut first = s.client();
    let mut second = s.client();
    let mut elsewhere = s.client();
    elsewhere.ip = "198.51.100.9:1".parse().unwrap();
    let a = first.login_mailbox(ADA, ADA_PASSWORD);
    let b = async {
        reached.notified().await;
        let connections = fake.connections();
        let same = second.login_mailbox(BEA, BEA_PASSWORD).await;
        assert_eq!(fake.connections(), connections, "refused without contact");
        let other = elsewhere.login_mailbox(BEA, BEA_PASSWORD).await;
        release.notify_one();
        (same, other)
    };
    let (a, (same, other)) = tokio::join!(a, b);
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(same.status, StatusCode::TOO_MANY_REQUESTS, "{}", same.body);
    assert_eq!(other.status, StatusCode::OK, "{}", other.body);
}

/// Finding 7: Mailbox Login creates at most the configured number of people;
/// beyond it the answer is the uniform 401, audited. Address variants share one
/// throttle budget.
#[tokio::test]
async fn mailbox_login_creates_at_most_the_configured_people() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    let s = TestServer::builder()
        .mail(MailOptions {
            max_mailbox_people: 1,
            ..mailfake::options(&fake)
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let wrong = s
        .client()
        .login_mailbox(BEA, "Wrong-Mailbox-Password")
        .await;
    let r = s.client().login_mailbox(BEA, BEA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body, wrong.body);
    assert_eq!(
        audit_entries(&s, "auth.mailbox_people_limit").await.len(),
        1
    );
    // Ada, already created, still signs in.
    assert_eq!(
        s.client().login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn address_variants_share_one_throttle_budget() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;
    let mut c = s.client();
    let r = c
        .login_mailbox("Ada+Spring@Example.COM", "Guess-Number-One")
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

/// Finding 8: the private-network statement is a stored Mail Server setting,
/// default off, set through the administrator API.
#[tokio::test]
async fn the_private_network_statement_is_stored_and_off_by_default() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let view = a.get("/api/v1/admin/settings/mail-server").await.json();
    assert_eq!(view["mailServer"]["privateNetwork"], false, "{view}");
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other", "privateNetwork": true,
                "imap": { "host": "mail.internal.example", "port": 993, "security": "tls" },
                "smtp": { "host": "mail.internal.example", "port": 465, "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let view = a.get("/api/v1/admin/settings/mail-server").await.json();
    assert_eq!(view["mailServer"]["privateNetwork"], true, "{view}");
}

/// Finding 10: a password rejected late (by a sync that started before a newer
/// password was stored) deletes only the password it used; the newer password and
/// the session that stored it stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_rejection_keeps_a_newer_password_and_its_session() {
    let (fake, s) = mailfake::start().await;
    fake.add_user(ADA, "Ada-Mailbox-Old-1");
    let mut old = mailbox_user(&s, ADA, "Ada-Mailbox-Old-1").await;
    let ids = ids_of(&mut old).await;
    let version_sql = "SELECT version FROM mail_secrets";
    let v1 = count(&s, version_sql).await;
    s.clock.advance(10);

    // The password changes on the mail server; a sync with the old one stalls.
    fake.add_user(ADA, "Ada-Mailbox-New-2");
    let (reached, release) = fake.hold("AUTHENTICATE");
    let sync = fill("/mail/accounts/{accountId}/sync", &ids);
    let mut new = s.client();
    let stalled = old.send(Method::POST, &sync, None, &[]);
    let meanwhile = async {
        reached.notified().await;
        let r = new.login_mailbox(ADA, "Ada-Mailbox-New-2").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        // Wait until the new password is stored.
        for _ in 0..100 {
            if count(&s, version_sql).await != v1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        release.notify_one();
    };
    let (stalled, ()) = tokio::join!(stalled, meanwhile);
    assert!(!stalled.status.is_success(), "{}", stalled.body);

    let v2 = count(&s, version_sql).await;
    assert_ne!(v2, v1, "the newer password is still stored");
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 1);
    assert_eq!(
        new.get("/api/v1/auth/session").await.status,
        StatusCode::OK,
        "the session that stored it stays"
    );
    assert_eq!(
        old.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED,
        "the older session ends"
    );
    let r = new.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
