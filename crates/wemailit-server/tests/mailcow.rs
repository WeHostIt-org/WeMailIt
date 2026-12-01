//! Administration · Mailcow against a fake Mailcow on 127.0.0.1 (see
//! `common::mailcowfake`): who may do what, the change gate, the refusal guard,
//! changes decided by the answer's content, secrets that are never returned or
//! kept, the one-time app password, the Reset Password link, address checks,
//! and that nothing is ever deleted in Mailcow.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::mailcowfake::{
    point_mail_server_at, FakeMailcow, DENIED_KEY, DKIM_PRIVATE, QUARANTINED_TEXT, RO_KEY, RW_KEY,
};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, API_KEY, USER_PASSWORD};
use serde_json::{json, Value};

const BASE: &str = "/api/v1/admin/mailcow";

/// A set-up server whose Mail Server is the fake (on a private network), and
/// the administrator's client.
async fn ready(fake: &FakeMailcow) -> TestServer {
    let s = fake.server();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c
        .post("/api/v1/setup/complete", &common::default_setup())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    point_mail_server_at(&s, fake, true);
    s
}

async fn admin(s: &TestServer) -> Client<'_> {
    let mut c = s.client();
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    c
}

fn connection(fake: &FakeMailcow, key: &str, changes: bool) -> Value {
    json!({
        "address": fake.address(),
        "keySource": "new",
        "apiKey": key,
        "changesAllowed": changes
    })
}

/// Confirms and saves a connection with `key`.
async fn connect(c: &mut Client<'_>, fake: &FakeMailcow, key: &str, changes: bool) -> Value {
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/connection"),
            &connection(fake, key, changes),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

fn assert_nothing_deleted(fake: &FakeMailcow) {
    for seen in fake.seen() {
        assert!(
            !seen.path.contains("/delete/") && seen.method != "DELETE",
            "a delete reached Mailcow: {} {}",
            seen.method,
            seen.path
        );
    }
}

/// Every change route with a valid body.
fn change_requests() -> Vec<(Method, String, Option<Value>)> {
    let lee = format!("{BASE}/mailboxes/lee.chen@example.com");
    vec![
        (
            Method::POST,
            format!("{BASE}/mailboxes"),
            Some(
                json!({ "localPart": "ravi", "domain": "example.com", "name": "Ravi Patel",
                         "quotaMib": 1024, "addPerson": false }),
            ),
        ),
        (
            Method::POST,
            format!("{lee}/state"),
            Some(json!({ "state": "sign_in_blocked" })),
        ),
        (Method::PUT, lee.clone(), Some(json!({ "name": "Lee C." }))),
        (
            Method::PUT,
            format!("{lee}/protocols"),
            Some(json!({ "imap": true, "pop3": false })),
        ),
        (
            Method::POST,
            format!("{lee}/password-link"),
            Some(json!({ "blockSignIn": false })),
        ),
        (
            Method::POST,
            format!("{lee}/app-passwords"),
            Some(json!({ "name": "Work Phone", "protocols": ["imap", "smtp"] })),
        ),
        (
            Method::POST,
            format!("{lee}/app-passwords/7/state"),
            Some(json!({ "active": false })),
        ),
        (
            Method::POST,
            format!("{BASE}/aliases"),
            Some(json!({ "address": "jobs@example.com", "goto": ["dana@example.com"] })),
        ),
        (
            Method::PUT,
            format!("{BASE}/aliases/3"),
            Some(json!({ "goto": ["dana@example.com"] })),
        ),
        (
            Method::POST,
            format!("{BASE}/aliases/3/state"),
            Some(json!({ "active": false })),
        ),
        (Method::POST, format!("{BASE}/quarantine/11/release"), None),
        (Method::POST, format!("{BASE}/queue/retry"), Some(json!({}))),
    ]
}

/// Sends every change route; each must be refused with `status` and `code`, and
/// nothing may reach Mailcow.
async fn every_change_refused(
    c: &mut Client<'_>,
    fake: &FakeMailcow,
    status: StatusCode,
    code: &str,
) {
    fake.clear_seen();
    for (method, path, body) in change_requests() {
        let r = c.send(method.clone(), &path, body.as_ref(), &[]).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (status, code),
            "{method} {path}: {}",
            r.body
        );
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn status_needs_an_administrator_and_shows_no_key() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    // Anonymous.
    let mut anon = s.client();
    assert_eq!(anon.get(BASE).await.status, StatusCode::UNAUTHORIZED);
    // An ordinary person.
    s.add_user("user@example.com", USER_PASSWORD).await;
    let mut u = s.client();
    u.login("user@example.com", USER_PASSWORD).await;
    for (method, path, body) in change_requests() {
        let r = u.send(method, &path, body.as_ref(), &[]).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden")
        );
    }
    let r = u.get(BASE).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The administrator, before setting anything up: the Mail Server's address
    // is suggested and its key is offered, never shown.
    let mut c = admin(&s).await;
    let st = c.get(BASE).await.json();
    assert_eq!(st["connection"], Value::Null);
    assert_eq!(st["suggestedAddress"], fake.address());
    assert_eq!(st["setupKeyAvailable"], true);
    assert!(
        fake.seen().is_empty(),
        "reading the status contacts Mailcow"
    );
    connect(&mut c, &fake, RW_KEY, true).await;
    let st = c.get(BASE).await.json();
    assert_eq!(st["connection"]["keyAccess"], "read_write");
    assert_eq!(st["connection"]["changesAllowed"], true);
    assert_eq!(
        st["connection"]["adminPage"],
        format!("{}/admin", fake.address())
    );
    assert_eq!(st["sessionConfirmed"], true);
    let all = c.log.join("\n");
    assert!(!all.contains(RW_KEY) && !all.contains(API_KEY));
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn test_tells_read_only_from_read_write_keys_and_changes_nothing() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    for (key, access) in [(RW_KEY, "read_write"), (RO_KEY, "read_only")] {
        fake.clear_seen();
        let r = c
            .post(&format!("{BASE}/test"), &connection(&fake, key, false))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.json()["keyAccess"], access);
        assert_eq!(r.json()["mailcowVersion"], "2026-10");
        assert_eq!(r.json()["domains"], 1);
        let seen: Vec<(String, String)> = fake
            .seen()
            .into_iter()
            .map(|s| (s.method, s.path))
            .collect();
        assert_eq!(
            seen,
            [
                ("GET".into(), "/api/v1/get/status/version".into()),
                ("GET".into(), "/api/v1/get/domain/all".into()),
                ("POST".into(), "/api/v1/edit/wemailit-key-check".into()),
            ]
        );
        // The probe has no items: nothing in Mailcow can change.
        assert_eq!(fake.seen()[2].body, json!({ "items": [], "attr": {} }));
    }
    // The First Time Setup key, for the Mail Server's own address.
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": fake.address(), "keySource": "setup" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.seen().last().unwrap().key, API_KEY);
    // Never for another host.
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": "https://mail.elsewhere.example", "keySource": "setup" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["keySource"]);
    // Nothing was saved by testing.
    assert_eq!(c.get(BASE).await.json()["connection"], Value::Null);
    // A read-only key cannot have changes on.
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/connection"),
            &connection(&fake, RO_KEY, true),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "mailcow_read_only_key")
    );
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn saving_needs_proof_and_the_key_is_kept_only_encrypted() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    fake.clear_seen();
    let r = c
        .put(
            &format!("{BASE}/connection"),
            &connection(&fake, RW_KEY, false),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required")
    );
    assert!(fake.seen().is_empty(), "nothing is sent before the proof");
    connect(&mut c, &fake, RW_KEY, false).await;
    // Turning changes on needs a fresh proof every time.
    s.clock.advance(600);
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": true }),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Turning it off needs none.
    s.clock.advance(600);
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["connection"]["changesAllowed"], false);
    // The key is in no answer, no audit entry and nowhere in the database in
    // the clear.
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(audit.body.contains("mailcow.connection.saved"));
    let all = c.log.join("\n");
    assert!(!all.contains(RW_KEY));
    let db = s.dir.db_bytes();
    assert!(!db.windows(RW_KEY.len()).any(|w| w == RW_KEY.as_bytes()));
    // Remove needs no proof, sends nothing to Mailcow and forgets the key.
    fake.clear_seen();
    let r = c
        .post(&format!("{BASE}/connection/remove"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["connection"], Value::Null);
    assert!(fake.seen().is_empty());
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": fake.address(), "keySource": "saved" }),
        )
        .await;
    assert_eq!(r.field_errors(), ["keySource"]);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn every_change_passes_the_gate_in_order() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    c.confirm_password(ADMIN_PASSWORD).await;
    // Not set up.
    every_change_refused(&mut c, &fake, StatusCode::CONFLICT, "mailcow_not_set_up").await;
    // A read-only key.
    connect(&mut c, &fake, RO_KEY, false).await;
    every_change_refused(&mut c, &fake, StatusCode::CONFLICT, "mailcow_read_only_key").await;
    // A read-write key with changes off.
    connect(&mut c, &fake, RW_KEY, false).await;
    every_change_refused(&mut c, &fake, StatusCode::CONFLICT, "mailcow_changes_off").await;
    // Changes on, but another session of the administrator has not confirmed.
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut other = admin(&s).await;
    every_change_refused(&mut other, &fake, StatusCode::FORBIDDEN, "confirm_required").await;
    // The recovery sign-in changes nothing.
    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    rec.confirm_password(ADMIN_PASSWORD).await;
    every_change_refused(&mut rec, &fake, StatusCode::FORBIDDEN, "forbidden").await;
    let r = rec
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(rec.get(BASE).await.json()["recoverySession"], true);

    // The first change of a session with a fresh proof confirms it for the
    // session; later changes need none.
    other.confirm_password(ADMIN_PASSWORD).await;
    let r = other
        .post(
            &format!("{BASE}/mailboxes/lee.chen@example.com/state"),
            &json!({ "state": "sign_in_blocked" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.clock.advance(3600);
    let r = other
        .post(
            &format!("{BASE}/mailboxes/lee.chen@example.com/state"),
            &json!({ "state": "allowed" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let changes = other.get(&format!("{BASE}/changes")).await.json();
    let actions: Vec<&str> = changes["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert!(actions.contains(&"mailcow.confirmed"), "{actions:?}");
    // Turning changes off makes every session confirm again.
    c.put(
        &format!("{BASE}/changes-allowed"),
        &json!({ "allowed": false }),
    )
    .await;
    c.confirm_password(ADMIN_PASSWORD).await;
    c.put(
        &format!("{BASE}/changes-allowed"),
        &json!({ "allowed": true }),
    )
    .await;
    every_change_refused(&mut other, &fake, StatusCode::FORBIDDEN, "confirm_required").await;
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn every_change_route_works_and_none_deletes() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    fake.clear_seen();
    for (method, path, body) in change_requests() {
        let r = c.send(method.clone(), &path, body.as_ref(), &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{method} {path}: {}", r.body);
    }
    let writes: Vec<String> = fake
        .seen()
        .into_iter()
        .filter(|s| s.method == "POST")
        .map(|s| s.path)
        .collect();
    assert_ne!(writes, Vec::<String>::new());
    for w in &writes {
        assert!(
            w.starts_with("/api/v1/add/") || w.starts_with("/api/v1/edit/"),
            "{w}"
        );
    }
    // Release asks Mailcow to release (which also trains the spam filter).
    let release = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/edit/qitem")
        .unwrap();
    assert_eq!(
        release.body,
        json!({ "items": [11], "attr": { "action": "release" } })
    );
    // Retry All flushes; nothing is deleted from the queue.
    let retry = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/edit/mailq")
        .unwrap();
    assert_eq!(retry.body["attr"]["action"], "flush");
    // App passwords are edited with their mailbox (or Mailcow moves them).
    let app = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/edit/app-passwd")
        .unwrap();
    assert_eq!(app.body["attr"]["username"], "lee.chen@example.com");
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn block_sign_in_reads_first_and_writes_are_decided_by_content() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let path = format!("{BASE}/mailboxes/lee.chen@example.com/state");
    fake.clear_seen();
    let r = c.post(&path, &json!({ "state": "sign_in_blocked" })).await;
    assert_eq!(r.json()["result"], "done", "{}", r.body);
    assert_eq!(fake.active("lee.chen@example.com"), 2);
    let seen = fake.seen();
    assert_eq!(seen[0].path, "/api/v1/get/mailbox/lee.chen@example.com");
    assert_eq!(
        seen[1].body,
        json!({ "items": ["lee.chen@example.com"], "attr": { "active": 2 } })
    );
    // Already so: nothing is sent.
    fake.clear_seen();
    let r = c.post(&path, &json!({ "state": "sign_in_blocked" })).await;
    assert_eq!(r.json()["result"], "already");
    assert!(fake.seen().iter().all(|s| s.method == "GET"));

    // HTTP 200 with `danger` is a refusal.
    fake.trouble(|t| {
        t.next_write =
            Some(json!([{ "type": "danger", "msg": ["mailbox_quota_exceeds_domain_quota"] }]));
    });
    let r = c.post(&path, &json!({ "state": "allowed" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "mailcow_refused"),
        "{}",
        r.body
    );
    assert_eq!(fake.active("lee.chen@example.com"), 2);
    // An answer that is not Mailcow's, or a server error: the outcome is unknown.
    fake.trouble(|t| t.next_write = Some(json!({ "something": "else" })));
    let r = c.post(&path, &json!({ "state": "allowed" })).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    fake.trouble(|t| t.next_write_status = Some(500));
    let r = c.post(&path, &json!({ "state": "allowed" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mailcow_outcome_unknown")
    );
    // Every attempt is recorded with its result.
    let changes = c.get(&format!("{BASE}/changes")).await.json();
    let results: Vec<(String, String)> = changes["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "mailcow.mailbox.sign_in_allowed")
        .map(|e| {
            (
                e["details"]["result"].as_str().unwrap().to_owned(),
                e["details"]["target"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(results.len(), 3, "{changes}");
    assert!(results.iter().any(|(r, _)| r == "refused"));
    assert!(results.iter().any(|(r, _)| r == "unknown"));
    // A write the read-only key is refused for marks the key read-only.
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn a_refused_key_is_never_retried_and_the_guard_pauses_first() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    fake.clear_seen();
    let wrong = "Wrong-Mailcow-Key-3k4l5m";
    for _ in 0..3 {
        let r = c
            .post(&format!("{BASE}/test"), &connection(&fake, wrong, false))
            .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::CONFLICT, "mailcow_key_refused"),
            "{}",
            r.body
        );
    }
    // One request per test: nothing was retried.
    assert_eq!(fake.seen().len(), 3);
    // The fourth is refused by WeMailIt itself, far below Mailcow's ban
    // (10 refusals in 10 minutes).
    let r = c
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "mailcow_paused")
    );
    assert!(r.json()["retryAfterSeconds"].as_i64().unwrap() > 0);
    assert_eq!(fake.seen().len(), 3);
    assert!(c.get(BASE).await.json()["pausedForSeconds"]
        .as_i64()
        .is_some_and(|s| s > 0));
    // After the window it asks again.
    s.clock.advance(601);
    let r = c
        .post(
            &format!("{BASE}/test"),
            &connection(&fake, DENIED_KEY, false),
        )
        .await;
    assert_eq!(r.code(), "mailcow_key_refused");
    assert!(r.json()["message"].as_str().unwrap().contains("address"));

    // A saved key Mailcow stops accepting is marked refused: reads stop
    // contacting Mailcow until it is tested or replaced.
    s.clock.advance(601);
    connect(&mut c, &fake, RW_KEY, true).await;
    fake.trouble(|t| t.refuse_all = true);
    fake.clear_seen();
    let r = c.get(&format!("{BASE}/overview")).await;
    assert_eq!(r.code(), "mailcow_key_refused", "{}", r.body);
    let after_first = fake.seen().len();
    assert_eq!(after_first, 1);
    for path in ["overview", "mailboxes", "quarantine"] {
        let r = c.get(&format!("{BASE}/{path}")).await;
        assert_eq!(r.code(), "mailcow_key_refused");
    }
    let r = c
        .post(
            &format!("{BASE}/mailboxes/lee.chen@example.com/state"),
            &json!({ "state": "sign_in_blocked" }),
        )
        .await;
    assert_eq!(r.code(), "mailcow_key_refused");
    assert_eq!(fake.seen().len(), after_first, "nothing retried");
    let st = c.get(BASE).await.json();
    assert_eq!(st["connection"]["keyRefused"]["reason"], "wrong_key");
    // People sees it too.
    assert_eq!(
        wemailit_server::mailcow::people::is_mailcow_control_available(&s.state)
            .await
            .unwrap(),
        wemailit_server::mailcow::people::Availability::KeyRefused
    );
    // Testing the saved key again, once Mailcow accepts it, clears the mark.
    fake.trouble(|t| t.refuse_all = false);
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": fake.address(), "keySource": "saved" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        c.get(BASE).await.json()["connection"]["keyRefused"],
        Value::Null
    );
    assert_eq!(
        c.get(&format!("{BASE}/overview")).await.status,
        StatusCode::OK
    );
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn the_app_password_is_shown_once_and_kept_nowhere() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let path = format!("{BASE}/mailboxes/lee.chen@example.com/app-passwords");
    let r = c
        .post(
            &path,
            &json!({ "name": "Work Phone", "protocols": ["imap", "smtp"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let password = r.json()["password"].as_str().unwrap().to_owned();
    assert_eq!(password.len(), 19, "{password}");
    assert_eq!(password.split('-').count(), 4);
    // Mailcow got the same value, with the mailbox and `active: 1`.
    let sent = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/add/app-passwd")
        .unwrap();
    assert_eq!(sent.body["app_passwd"], password.as_str());
    assert_eq!(sent.body["username"], "lee.chen@example.com");
    assert_eq!(sent.body["active"], 1);
    assert_eq!(
        sent.body["protocols"],
        json!(["imap_access", "smtp_access"])
    );
    // Never again: not in the list, the audit log or the database.
    let list = c.get(&path).await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(!list.body.contains(&password));
    assert!(!list.body.contains("must-never-be-read"));
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(audit.body.contains("mailcow.app_password.created"));
    assert!(!audit.body.contains(&password));
    let db = s.dir.db_bytes();
    assert!(!db.windows(password.len()).any(|w| w == password.as_bytes()));
    assert_eq!(
        c.log.iter().filter(|l| l.contains(&password)).count(),
        1,
        "shown in exactly one answer"
    );
    // Two app passwords are never the same.
    let r2 = c
        .post(&path, &json!({ "name": "Tablet", "protocols": ["imap"] }))
        .await;
    assert_ne!(r2.json()["password"], password.as_str());
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn reset_link_blocks_sign_in_until_the_new_password_is_set() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let r = c
        .post(
            &format!("{BASE}/mailboxes/lee.chen@example.com/password-link"),
            &json!({ "blockSignIn": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["blockedSignIn"], true);
    assert_eq!(fake.active("lee.chen@example.com"), 2);
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 43);
    // The mailbox list shows an open link (never its token).
    let list = c.get(&format!("{BASE}/mailboxes")).await;
    assert!(!list.body.contains(&token));
    // The person, without a session.
    let mut p = s.client();
    let r = p
        .post("/api/v1/mailbox-password/check", &json!({ "token": token }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["mailbox"], "lee.chen@example.com");
    let weak = p
        .post(
            "/api/v1/mailbox-password/set",
            &json!({ "token": token, "password": "short" }),
        )
        .await;
    assert_eq!(weak.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(weak.field_errors(), ["password"]);
    let new_password = "Lee-New-Pa55phrase-Harbor";
    fake.clear_seen();
    let r = p
        .post(
            "/api/v1/mailbox-password/set",
            &json!({ "token": token, "password": new_password }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let edit = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/edit/mailbox")
        .unwrap();
    assert_eq!(edit.body["attr"]["password"], new_password);
    assert_eq!(edit.body["attr"]["force_pw_update"], 0);
    assert_eq!(edit.body["attr"]["active"], 1);
    assert_eq!(fake.active("lee.chen@example.com"), 1);
    // Used once.
    for route in ["check", "set"] {
        let r = p
            .post(
                &format!("/api/v1/mailbox-password/{route}"),
                &json!({ "token": token, "password": new_password }),
            )
            .await;
        assert!(
            matches!(r.status, StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST),
            "{route}: {}",
            r.body
        );
    }
    // Neither the token nor the password is kept or recorded.
    let db = s.dir.db_bytes();
    for secret in [token.as_str(), new_password] {
        assert!(!db.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(audit.body.contains("mailcow.mailbox.password_set"));
    assert!(!audit.body.contains(new_password) && !audit.body.contains(&token));
    // A mailbox an administrator blocked stays blocked after the password is set.
    let r = c
        .post(
            &format!("{BASE}/mailboxes/priya.nair@example.com/password-link"),
            &json!({ "blockSignIn": true }),
        )
        .await;
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    let r = p
        .post(
            "/api/v1/mailbox-password/set",
            &json!({ "token": token, "password": "Priya-New-Pa55phrase-Lake" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(fake.active("priya.nair@example.com"), 2);
    // A turned-off mailbox gets no link.
    let r = c
        .post(
            &format!("{BASE}/mailboxes/old.intern@example.com/password-link"),
            &json!({ "blockSignIn": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // An unknown or malformed token.
    let r = p
        .post(
            "/api/v1/mailbox-password/check",
            &json!({ "token": "A".repeat(43) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn add_mailbox_blocks_sign_in_and_can_add_a_person() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "ravi.patel", "domain": "example.com", "name": "Ravi Patel",
                     "quotaMib": 5120, "addPerson": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["address"], "ravi.patel@example.com");
    assert_eq!(v["personAdded"], true);
    assert_eq!(v["linkToken"].as_str().unwrap().len(), 43);
    let add = fake
        .seen()
        .into_iter()
        .find(|s| s.path == "/api/v1/add/mailbox")
        .unwrap();
    assert_eq!(add.body["active"], 2);
    assert_eq!(add.body["force_pw_update"], 0);
    assert_eq!(add.body["quota"], 5120);
    // The password nobody sees is not in any answer or the database.
    let unseen = add.body["password"].as_str().unwrap().to_owned();
    assert!(!c.log.join("\n").contains(&unseen));
    let db = s.dir.db_bytes();
    assert!(!db.windows(unseen.len()).any(|w| w == unseen.as_bytes()));
    let n: i64 = s.dir.sql(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM users WHERE email = 'ravi.patel@example.com' AND role = 'user'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(n, 1);
    // Mailcow refuses an address it has: nothing else happens.
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "ravi.patel", "domain": "example.com", "name": "Ravi Patel",
                     "quotaMib": 5120, "addPerson": true }),
        )
        .await;
    assert_eq!(r.code(), "mailcow_refused", "{}", r.body);
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("already exists"));
    // Bad input never reaches Mailcow.
    fake.clear_seen();
    for local in ["a/b", "a b", "../x", ""] {
        let r = c
            .post(
                &format!("{BASE}/mailboxes"),
                &json!({ "localPart": local, "domain": "example.com", "name": "X",
                         "quotaMib": 1, "addPerson": false }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{local}");
    }
    assert!(fake.seen().is_empty());
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn reads_keep_neither_mail_nor_a_private_key_and_change_nothing() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RO_KEY, false).await;
    fake.clear_seen();
    for path in [
        "overview",
        "mailboxes",
        "aliases",
        "domains",
        "quarantine",
        "queue",
        "logs/postfix",
        "logs/spam_filter",
        "changes",
        "mailboxes/lee.chen@example.com/app-passwords",
    ] {
        let r = c.get(&format!("{BASE}/{path}")).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body);
        assert!(!r.body.contains(QUARANTINED_TEXT), "{path}");
        assert!(!r.body.contains(DKIM_PRIVATE), "{path}");
        assert!(!r.body.contains("must-never-be-read"), "{path}");
    }
    assert!(
        fake.seen().iter().all(|s| s.method == "GET"),
        "reads never write"
    );
    let q = c.get(&format!("{BASE}/quarantine")).await.json();
    let reasons = &q["items"][0]["reasons"];
    assert_eq!(reasons[0]["name"], "PHISHING");
    assert_eq!(reasons[1]["name"], "BAD_REP");
    let d = c.get(&format!("{BASE}/domains")).await.json();
    assert_eq!(d["domains"][0]["dkim"], "2048-bit key, selector \"dkim\"");
    let m = c.get(&format!("{BASE}/mailboxes")).await.json();
    let lee = m["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["address"] == "lee.chen@example.com")
        .unwrap()
        .clone();
    assert_eq!(lee["state"], "allowed");
    assert_eq!(lee["protocols"]["pop3"], false);
    // Dana is the administrator: matched to the person by address.
    let dana = m["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["address"] == "dana@example.com")
        .unwrap()
        .clone();
    assert_eq!(dana["person"]["name"], "Dana Reyes");
    let db = s.dir.db_bytes();
    for secret in [QUARANTINED_TEXT, DKIM_PRIVATE] {
        assert!(!db.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
    // An unknown log kind is refused by WeMailIt.
    let r = c.get(&format!("{BASE}/logs/../../delete")).await;
    assert_ne!(r.status, StatusCode::OK);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn addresses_are_checked_before_anything_is_sent() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    let port = fake.port;
    fake.clear_seen();
    for address in [
        format!("http://127.0.0.1:{port}"),
        format!("https://admin:secret@127.0.0.1:{port}"),
        format!("https://127.0.0.1:{port}/admin"),
        format!("https://127.0.0.1:{port}/?next=x"),
        format!("https://127.0.0.1:{port}/#x"),
        "ftp://mail.example.com".to_owned(),
        String::new(),
    ] {
        let r = c
            .post(
                &format!("{BASE}/test"),
                &json!({ "address": address, "keySource": "new", "apiKey": RW_KEY }),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{address}: {}",
            r.body
        );
        assert_eq!(r.field_errors(), ["address"], "{address}");
    }
    assert!(fake.seen().is_empty());
    // A private address is contacted only for the Mail Server's own host when
    // the administrator stated it is on a private network.
    point_mail_server_at(&s, &fake, false);
    let r = c
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mailcow_unreachable"),
        "{}",
        r.body
    );
    point_mail_server_at(&s, &fake, true);
    // Other loopback spellings are not the Mail Server's host: never contacted.
    for address in [
        format!("https://localhost:{port}"),
        "https://2130706433".to_owned(),
        "https://[::1]".to_owned(),
    ] {
        let r = c
            .post(
                &format!("{BASE}/test"),
                &json!({ "address": address, "keySource": "new", "apiKey": RW_KEY }),
            )
            .await;
        assert_eq!(r.code(), "mailcow_unreachable", "{address}: {}", r.body);
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    // A redirect is not followed.
    fake.trouble(|t| t.redirect = true);
    let r = c
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(r.code(), "mailcow_unreachable");
    assert_eq!(fake.seen().len(), 1);
    fake.trouble(|t| t.redirect = false);
    // Oversized answers are cut off.
    connect(&mut c, &fake, RW_KEY, false).await;
    fake.trouble(|t| t.oversized = true);
    let r = c.get(&format!("{BASE}/mailboxes")).await;
    assert_eq!(r.code(), "mailcow_unreachable", "{}", r.body);
    fake.trouble(|t| t.oversized = false);
    // A Mailcow that does not answer in time.
    fake.trouble(|t| t.slow = Some(std::time::Duration::from_secs(12)));
    let r = c.get(&format!("{BASE}/overview")).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::GATEWAY_TIMEOUT, "mailcow_unreachable")
    );
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn a_certificate_nobody_trusts_is_refused() {
    let fake = FakeMailcow::start().await;
    // A server without the test trust root.
    let s = TestServer::new();
    let mut c = s.set_up().await;
    point_mail_server_at(&s, &fake, true);
    let r = c
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mailcow_unreachable"),
        "{}",
        r.body
    );
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("certificate"));
    assert!(
        fake.seen().is_empty(),
        "no request is sent over an untrusted connection"
    );
}

#[tokio::test]
async fn people_can_block_and_allow_sign_in() {
    use wemailit_server::mailcow::people::{
        is_mailcow_control_available, set_mailbox_sign_in_blocked, Availability, SignInChange,
    };
    use wemailit_server::mailcow::Actor;
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    assert_eq!(
        is_mailcow_control_available(&s.state).await.unwrap(),
        Availability::NotSetUp
    );
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RO_KEY, false).await;
    assert_eq!(
        is_mailcow_control_available(&s.state).await.unwrap(),
        Availability::ReadOnlyKey
    );
    connect(&mut c, &fake, RW_KEY, false).await;
    assert_eq!(
        is_mailcow_control_available(&s.state).await.unwrap(),
        Availability::ChangesOff
    );
    connect(&mut c, &fake, RW_KEY, true).await;
    assert_eq!(
        is_mailcow_control_available(&s.state).await.unwrap(),
        Availability::Available
    );
    let who = Actor {
        user_id: 1,
        email: ADMIN_EMAIL.to_owned(),
        client_ip: "203.0.113.10".to_owned(),
    };
    let r = set_mailbox_sign_in_blocked(&s.state, &who, "lee.chen@example.com", true).await;
    assert_eq!(r.unwrap(), SignInChange::Blocked);
    assert_eq!(fake.active("lee.chen@example.com"), 2);
    let r = set_mailbox_sign_in_blocked(&s.state, &who, "lee.chen@example.com", true).await;
    assert_eq!(r.unwrap(), SignInChange::AlreadyBlocked);
    let r = set_mailbox_sign_in_blocked(&s.state, &who, "lee.chen@example.com", false).await;
    assert_eq!(r.unwrap(), SignInChange::Allowed);
    let r = set_mailbox_sign_in_blocked(&s.state, &who, "old.intern@example.com", true).await;
    assert_eq!(r.unwrap(), SignInChange::TurnedOff);
    assert_eq!(fake.active("old.intern@example.com"), 0);
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(audit.body.contains("\"via\":\"people\""), "{}", audit.body);
    assert_nothing_deleted(&fake);
}
