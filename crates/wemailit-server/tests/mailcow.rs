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
    set_up(fake, fake.server()).await
}

/// `s` set up, with the fake as its Mail Server.
async fn set_up(fake: &FakeMailcow, s: TestServer) -> TestServer {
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
            format!("{lee}/link-to-me"),
            Some(json!({ "allowed": true })),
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
    s.signed_in_long_ago();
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
    // Turning changes on needs a proof too.
    s.signed_in_long_ago();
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
    s.signed_in_long_ago();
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
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The recovery sign-in changes nothing, except Reset Password for another
    // person ("admins can recover everything", 2026-12-05; see
    // `the_recovery_sign_in_can_make_a_reset_link_for_another_person`).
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
    fake.clear_seen();
    for (method, path, body) in change_requests()
        .into_iter()
        .filter(|(_, p, _)| !p.ends_with("/password-link"))
    {
        let r = rec.send(method.clone(), &path, body.as_ref(), &[]).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{method} {path}: {}",
            r.body
        );
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    let r = rec
        .post(&format!("{BASE}/test"), &connection(&fake, RW_KEY, false))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(rec.get(BASE).await.json()["recoverySession"], true);

    // Everyday changes never ask Confirm It Is You; what opens somebody else's
    // mail does.
    let mut other = admin(&s).await;
    s.signed_in_long_ago();
    let lee = format!("{BASE}/mailboxes/lee.chen@example.com");
    for state in ["sign_in_blocked", "allowed"] {
        let r = other
            .post(&format!("{lee}/state"), &json!({ "state": state }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    fake.clear_seen();
    let r = other
        .post(
            &format!("{lee}/password-link"),
            &json!({ "blockSignIn": true }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    let r = other
        .post(
            &format!("{lee}/app-passwords"),
            &json!({ "name": "Phone", "protocols": ["imap"] }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    assert!(no_change_sent(&fake), "{:?}", fake.seen());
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
        // Link To Me needs a mail server as well: tests/link_to_me.rs.
        if path.ends_with("/link-to-me") {
            continue;
        }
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

/// "Admins can recover everything" (owner's decision, 2026-12-05): an
/// administrator on the recovery sign-in can make a Reset Password link for
/// another person's mailbox. A fresh proof every time (the session's Mailcow
/// confirmation is not enough), never their own mailbox, the rest of the gate
/// as always, and audited with `fromRecoverySignIn`. Only for the mailbox of a
/// person who is not an administrator (security review M1). Withdraw Link works
/// on the same terms (L2); every other change stays refused; not for someone
/// who is not an administrator.
#[tokio::test]
async fn the_recovery_sign_in_can_make_a_reset_link_for_another_person() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, false).await;
    let lee = format!("{BASE}/mailboxes/lee.chen@example.com/password-link");
    // Lee is a person; Priya is another administrator.
    s.add_user(LEE, USER_PASSWORD).await;
    s.add_user(PRIYA, USER_PASSWORD).await;
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET role = 'administrator' WHERE email = ?1",
            wemailit_sql::params![PRIYA],
        )
        .unwrap();
    });

    // Someone who is not an administrator.
    s.add_user("user@example.com", USER_PASSWORD).await;
    let mut user = s.client();
    user.login("user@example.com", USER_PASSWORD).await;
    user.confirm_password(USER_PASSWORD).await;
    let r = user.post(&lee, &json!({ "blockSignIn": true })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );

    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    fake.clear_seen();
    // A fresh proof first, before anything else.
    let r = rec.post(&lee, &json!({ "blockSignIn": true })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    rec.confirm_password(ADMIN_PASSWORD).await;
    // The rest of the gate still applies: changes are off.
    let r = rec.post(&lee, &json!({ "blockSignIn": true })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "mailcow_changes_off"),
        "{}",
        r.body
    );
    // Never the administrator's own mailbox (in any letter case), another
    // administrator's, or one without a WeMailIt person (a shared one); for
    // Make Link and Withdraw Link alike, and before Mailcow is asked anything.
    for (address, why) in [
        ("Dana@Example.com", "own"),
        (PRIYA, "not an administrator"),
        (INTERN, "not an administrator"),
        (NOBODY, "not an administrator"),
    ] {
        for route in ["password-link", "password-link/withdraw"] {
            let r = rec
                .post(
                    &format!("{BASE}/mailboxes/{address}/{route}"),
                    &json!({ "blockSignIn": true }),
                )
                .await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::CONFLICT, "conflict"),
                "{address} {route}: {}",
                r.body
            );
            assert!(r.body.contains(why), "{address} {route}: {}", r.body);
        }
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The link itself.
    let r = rec.post(&lee, &json!({ "blockSignIn": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["blockedSignIn"], true);
    assert_eq!(fake.active("lee.chen@example.com"), 2);
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    let mut p = s.client();
    let r = p
        .post("/api/v1/mailbox-password/check", &json!({ "token": token }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Audited with who made it and that the recovery sign-in was used.
    let rows: Vec<(String, String)> = s.dir.sql(|c| {
        c.query_map(
            "SELECT actor, details FROM audit_log \
             WHERE action IN ('mailcow.mailbox.password_link', 'mailcow.mailbox.sign_in_blocked') \
             ORDER BY id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    });
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (actor, details) in &rows {
        assert_eq!(actor, ADMIN_EMAIL);
        let d: Value = serde_json::from_str(details).unwrap();
        assert_eq!(d["fromRecoverySignIn"], true, "{d}");
    }
    // Once the proof is old, it is asked again.
    s.signed_in_long_ago();
    let r = rec.post(&lee, &json!({ "blockSignIn": false })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    // Withdraw Link works, with a fresh proof, and is audited as such.
    let r = rec.post(&format!("{lee}/withdraw"), &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    rec.confirm_password(ADMIN_PASSWORD).await;
    fake.clear_seen();
    let r = rec.post(&format!("{lee}/withdraw"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["result"], "done", "{}", r.body);
    assert_eq!(r.json()["linksWithdrawn"], 1, "{}", r.body);
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    let r = p
        .post("/api/v1/mailbox-password/check", &json!({ "token": token }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let (actor, details): (String, String) = s.dir.sql(|c| {
        c.query_row(
            "SELECT actor, details FROM audit_log \
             WHERE action = 'mailcow.mailbox.password_link_withdrawn' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    });
    assert_eq!(actor, ADMIN_EMAIL);
    let d: Value = serde_json::from_str(&details).unwrap();
    assert_eq!(d["fromRecoverySignIn"], true, "{d}");
    // The other changes stay refused, even with a proof.
    let r = rec
        .post(
            &format!("{BASE}/mailboxes/lee.chen@example.com/state"),
            &json!({ "state": "allowed" }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
    // A normal session's link records false.
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .post(
            &format!("{BASE}/mailboxes/priya.nair@example.com/password-link"),
            &json!({ "blockSignIn": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let last: String = s.dir.sql(|c| {
        c.query_row(
            "SELECT details FROM audit_log WHERE action = 'mailcow.mailbox.password_link' \
             ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    let last: Value = serde_json::from_str(&last).unwrap();
    assert_eq!(last["fromRecoverySignIn"], false);
    assert_nothing_deleted(&fake);
}

/// Security review M2: from the recovery sign-in "own mailbox" is also a mail
/// account linked to the administrator's own person (linked or unlinked), and
/// a domain matches in its Unicode and its ASCII (punycode) form.
#[tokio::test]
async fn the_recovery_sign_in_never_resets_the_administrators_own_mailbox_in_any_form() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    // Mailboxes the administrator linked: one still linked (a person also has
    // that address, so only the link makes it the administrator's), one
    // unlinked, one with a Unicode domain.
    s.add_user(LEE, USER_PASSWORD).await;
    s.dir.sql(|c| {
        c.batch(
            "INSERT INTO mail_account_links (owner, account_id, user_id, email, state, linked_at, changed_at)
             SELECT 'user:' || public_id, 901, id, 'Lee.Chen@example.com', 'linked', 1, 1
               FROM users WHERE email = 'dana@example.com';
             INSERT INTO mail_account_links (owner, account_id, user_id, email, state, linked_at, changed_at)
             SELECT 'user:' || public_id, 902, id, 'old.box@example.com', 'unlinked', 1, 1
               FROM users WHERE email = 'dana@example.com';
             INSERT INTO mail_account_links (owner, account_id, user_id, email, state, linked_at, changed_at)
             SELECT 'user:' || public_id, 903, id, 'dana@bücher.example', 'linked', 1, 1
               FROM users WHERE email = 'dana@example.com';",
        )
        .unwrap();
    });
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
    // Their WeMailIt address with a Unicode domain, asked in punycode.
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET email = 'dana@exämple.com' WHERE email = 'dana@example.com'",
            [],
        )
        .unwrap();
    });
    fake.clear_seen();
    for address in [
        "lee.chen@example.com",
        "old.box@example.com",
        "dana@xn--bcher-kva.example",
        "dana@xn--exmple-cua.com",
    ] {
        for route in ["password-link", "password-link/withdraw"] {
            let r = rec
                .post(
                    &format!("{BASE}/mailboxes/{address}/{route}"),
                    &json!({ "blockSignIn": true }),
                )
                .await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::CONFLICT, "conflict"),
                "{address} {route}: {}",
                r.body
            );
            assert!(r.body.contains("your own"), "{address} {route}: {}", r.body);
        }
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    assert_eq!(fake.active(LEE), 1);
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
    // People records the change (`person.mailcow_*`); this function records none.
    assert_eq!(audit_count(&s, "mailcow.mailbox.sign_in_blocked"), 0);
    assert_eq!(audit_count(&s, "mailcow.mailbox.sign_in_allowed"), 0);
    assert_nothing_deleted(&fake);
}

fn audit_count(s: &TestServer, action: &str) -> i64 {
    let action = action.to_owned();
    s.dir.sql(move |c| {
        c.query_row(
            "SELECT COUNT(*) FROM audit_log WHERE action = ?1",
            wemailit_sql::params![action],
            |r| r.get(0),
        )
        .unwrap()
    })
}

/// Makes a Reset Password link for `mailbox`; returns its token.
async fn make_link(c: &mut Client<'_>, mailbox: &str, block: bool) -> String {
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{mailbox}/password-link"),
            &json!({ "blockSignIn": block }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["linkToken"].as_str().unwrap().to_owned()
}

async fn set_with(p: &mut Client<'_>, token: &str, password: &str) -> common::Res {
    p.post(
        "/api/v1/mailbox-password/set",
        &json!({ "token": token, "password": password }),
    )
    .await
}

async fn check(p: &mut Client<'_>, token: &str) -> StatusCode {
    p.post("/api/v1/mailbox-password/check", &json!({ "token": token }))
        .await
        .status
}

fn withdrawn_rows(s: &TestServer) -> i64 {
    s.dir.sql(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM mailcow_password_links WHERE withdrawn_at IS NOT NULL",
            [],
            |r| r.get::<i64>(0),
        )
        .unwrap()
    })
}

#[tokio::test]
async fn block_sign_in_and_turn_off_withdraw_open_links() {
    use wemailit_server::mailcow::people::{set_mailbox_sign_in_blocked, SignInChange};
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let mut p = s.client();
    let lee = "lee.chen@example.com";

    // Monday: a link that blocks sign-in. Tuesday: the administrator presses
    // Block Sign-In; Mailcow already has it blocked (because of the link), and
    // the link stops working anyway.
    let token = make_link(&mut c, lee, true).await;
    assert_eq!(fake.active(lee), 2);
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/state"),
            &json!({ "state": "sign_in_blocked" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["result"], "already");
    assert_eq!(r.json()["linksWithdrawn"], 1);
    fake.clear_seen();
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    let r = set_with(&mut p, &token, "Lee-New-Pa55phrase-Harbor").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fake.active(lee), 2, "the block stays");
    assert!(fake.seen().is_empty(), "Mailcow was not contacted");
    // The mailbox list shows no open link any more.
    let list = c.get(&format!("{BASE}/mailboxes")).await.json();
    let row = list["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["address"] == lee)
        .unwrap()
        .clone();
    assert_eq!(row["resetLinkExpiresAt"], Value::Null, "{row}");

    // Turn Off withdraws too (the link holder could otherwise still set a
    // password that works once the mailbox is turned on again).
    let token = make_link(&mut c, "dana@example.com", false).await;
    let r = c
        .post(
            &format!("{BASE}/mailboxes/dana@example.com/state"),
            &json!({ "state": "turned_off" }),
        )
        .await;
    assert_eq!(r.json()["result"], "done");
    assert_eq!(r.json()["linksWithdrawn"], 1);
    fake.clear_seen();
    let r = set_with(&mut p, &token, "Dana-New-Pa55phrase-River").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert!(fake.seen().is_empty());

    // People's Block Sign-In withdraws as well.
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/state"),
            &json!({ "state": "allowed" }),
        )
        .await;
    assert_eq!(r.json()["linksWithdrawn"], 0);
    let token = make_link(&mut c, lee, true).await;
    let who = wemailit_server::mailcow::Actor {
        user_id: 1,
        email: ADMIN_EMAIL.to_owned(),
        client_ip: "203.0.113.10".to_owned(),
    };
    let r = set_mailbox_sign_in_blocked(&s.state, &who, lee, true).await;
    assert_eq!(r.unwrap(), SignInChange::AlreadyBlocked);
    let r = set_with(&mut p, &token, "Lee-Other-Pa55phrase-Bay").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fake.active(lee), 2);

    // The rows are kept, marked withdrawn; each withdrawal is audited.
    assert_eq!(withdrawn_rows(&s), 3);
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert_eq!(
        audit
            .body
            .matches("mailcow.mailbox.password_link_withdrawn")
            .count(),
        3,
        "{}",
        audit.body
    );
    assert!(!audit.body.contains(&token));
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn withdraw_link_stops_a_link_at_once() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let mut p = s.client();
    let lee = "lee.chen@example.com";
    let token = make_link(&mut c, lee, false).await;
    assert_eq!(check(&mut p, &token).await, StatusCode::OK);
    // Withdraw Link works with changes switched off: it only takes power away
    // and does not contact Mailcow.
    let r = c
        .put(
            &format!("{BASE}/changes-allowed"),
            &json!({ "allowed": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    fake.clear_seen();
    let path = format!("{BASE}/mailboxes/{lee}/password-link/withdraw");
    let r = c.post(&path, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["result"], "done");
    assert_eq!(r.json()["linksWithdrawn"], 1);
    assert!(fake.seen().is_empty());
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    // Nothing open any more.
    let r = c.post(&path, &json!({})).await;
    assert_eq!(r.json()["result"], "already");
    assert_eq!(r.json()["linksWithdrawn"], 0);
    // Administrators only.
    let mut user = s.client();
    s.add_user("user@example.com", USER_PASSWORD).await;
    user.login("user@example.com", USER_PASSWORD).await;
    let r = user.post(&path, &json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let audit = c.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(
        audit.body.contains("\"why\":\"withdrawn\""),
        "{}",
        audit.body
    );

    // A link for a mailbox that was turned off in Mailcow itself does not
    // set a password, and stops working.
    connect(&mut c, &fake, RW_KEY, true).await;
    let token = make_link(&mut c, "dana@example.com", false).await;
    fake.set_active("dana@example.com", 0);
    fake.clear_seen();
    let r = set_with(&mut p, &token, "Dana-New-Pa55phrase-River").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert!(
        !fake.seen().iter().any(|x| x.path == "/api/v1/edit/mailbox"),
        "no password was sent"
    );
    fake.set_active("dana@example.com", 1);
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    // A newer link replaces an older one (kept, marked withdrawn).
    let first = make_link(&mut c, lee, false).await;
    let second = make_link(&mut c, lee, false).await;
    assert_eq!(check(&mut p, &first).await, StatusCode::NOT_FOUND);
    assert_eq!(check(&mut p, &second).await, StatusCode::OK);
    // Removing the connection withdraws every open link.
    let r = c
        .post(&format!("{BASE}/connection/remove"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(check(&mut p, &second).await, StatusCode::NOT_FOUND);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn a_link_used_while_it_is_withdrawn_never_undoes_the_block() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let lee = "lee.chen@example.com";
    let state_path = format!("{BASE}/mailboxes/{lee}/state");
    let mut outcomes = std::collections::BTreeSet::new();
    for round in 0..4 {
        // Allow, then a link that blocks sign-in.
        c.post(&state_path, &json!({ "state": "allowed" })).await;
        let token = make_link(&mut c, lee, true).await;
        let mut p = s.client();
        let password = format!("Lee-Round{round}-Pa55phrase-Harbor");
        let blocked = json!({ "state": "sign_in_blocked" });
        let (set, block) = tokio::join!(
            set_with(&mut p, &token, &password),
            c.post(&state_path, &blocked),
        );
        assert_eq!(block.status, StatusCode::OK, "{}", block.body);
        // Whichever came first, the block holds at the end.
        assert_eq!(
            fake.active(lee),
            2,
            "round {round}: {} {}",
            set.body,
            block.body
        );
        match set.status {
            StatusCode::NO_CONTENT => {
                // The password was set first; the block then found sign-in
                // allowed and blocked it, with no link left to withdraw.
                assert_eq!(block.json()["result"], "done");
                assert_eq!(block.json()["linksWithdrawn"], 0);
            }
            StatusCode::NOT_FOUND => {
                assert_eq!(block.json()["linksWithdrawn"], 1);
            }
            other => panic!("round {round}: {other} {}", set.body),
        }
        outcomes.insert(set.status.as_u16());
    }
    // Withdraw Link against a use at the same moment: one of them wins whole.
    for round in 0..4 {
        let token = make_link(&mut c, lee, false).await;
        let mut p = s.client();
        let password = format!("Lee-Race{round}-Pa55phrase-Lake");
        let path = format!("{BASE}/mailboxes/{lee}/password-link/withdraw");
        let empty = json!({});
        let (set, withdraw) =
            tokio::join!(set_with(&mut p, &token, &password), c.post(&path, &empty),);
        let n = withdraw.json()["linksWithdrawn"].as_i64().unwrap();
        assert!(
            (set.status == StatusCode::NO_CONTENT && n == 0)
                || (set.status == StatusCode::NOT_FOUND && n == 1),
            "round {round}: {} {}",
            set.body,
            withdraw.body
        );
    }
    assert!(!outcomes.is_empty());
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn two_uses_at_once_set_the_password_once_and_failures_are_honest() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let lee = "lee.chen@example.com";
    let token = make_link(&mut c, lee, true).await;
    fake.clear_seen();
    let mut p1 = s.client();
    let mut p2 = s.client();
    let (a, b) = tokio::join!(
        set_with(&mut p1, &token, "Lee-First-Pa55phrase-Harbor"),
        set_with(&mut p2, &token, "Lee-Second-Pa55phrase-Lake"),
    );
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [204, 404], "{} {}", a.body, b.body);
    let edits = fake
        .seen()
        .into_iter()
        .filter(|x| x.path == "/api/v1/edit/mailbox")
        .count();
    assert_eq!(edits, 1, "the password went to Mailcow once");
    assert_eq!(fake.active(lee), 1);

    // Mailcow refuses the password (its own rules): nothing changed, so the
    // link works again.
    let token = make_link(&mut c, lee, false).await;
    let mut p = s.client();
    fake.trouble(|t| {
        t.next_write = Some(json!([{ "type": "danger", "msg": ["password_complexity"] }]));
    });
    let r = set_with(&mut p, &token, "Lee-Third-Pa55phrase-Harbor").await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "mailcow_refused"),
        "{}",
        r.body
    );
    assert_eq!(check(&mut p, &token).await, StatusCode::OK);
    // Mailcow cannot take it now (changes switched off): owner's words only,
    // and the link still works.
    c.put(
        &format!("{BASE}/changes-allowed"),
        &json!({ "allowed": false }),
    )
    .await;
    let r = set_with(&mut p, &token, "Lee-Third-Pa55phrase-Harbor").await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, "mail_server_unavailable"),
        "{}",
        r.body
    );
    let message = r.json()["message"].as_str().unwrap().to_owned();
    assert_eq!(
        message,
        "The mail server cannot take a new password right now. Ask your administrator."
    );
    for word in ["Mailcow", "Connection", "API", "key", "switched"] {
        assert!(!r.body.contains(word), "{word}: {}", r.body);
    }
    assert_eq!(check(&mut p, &token).await, StatusCode::OK);
    // The answer is lost: the password may be set, so the link is spent.
    connect(&mut c, &fake, RW_KEY, true).await;
    fake.trouble(|t| t.next_write_status = Some(500));
    let r = set_with(&mut p, &token, "Lee-Fourth-Pa55phrase-Harbor").await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mailcow_outcome_unknown"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("Mailcow"), "{}", r.body);
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn requests_queued_behind_a_refused_key_are_not_sent() {
    use wemailit_server::mailcow::client::Read;
    use wemailit_server::mailcow::http::{Address, Reach};
    use wemailit_server::mailcow::{self as mc, Target};
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    // Ten Tests of a wrong key at once: the key was never accepted, so they go
    // one at a time, and the nine behind the first 401 are never sent.
    fake.clear_seen();
    let address = Address::parse(&fake.address()).unwrap();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let st = s.state.clone();
        let target = Target::unsaved(
            address.clone(),
            Reach {
                private_network: true,
            },
            zeroize::Zeroizing::new("Wrong-Mailcow-Key-3k4l5m".to_owned()),
        );
        tasks.spawn(async move { mc::test(&st, &target).await.map(|_| ()) });
    }
    let mut refused = 0;
    while let Some(r) = tasks.join_next().await {
        match r.unwrap() {
            Err(mc::MailcowError::KeyRefused(_)) => refused += 1,
            Err(mc::MailcowError::Paused { .. } | mc::MailcowError::Unreachable(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(refused >= 1);
    assert_eq!(fake.seen().len(), 1, "{:?}", fake.seen());

    // A saved key Mailcow accepted, then stops accepting while ten reads are
    // under way at once: no more reach Mailcow than run at the same moment.
    s.clock.advance(601);
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, false).await;
    fake.trouble(|t| {
        t.refuse_all = true;
        t.slow = Some(std::time::Duration::from_millis(300));
    });
    fake.clear_seen();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let st = s.state.clone();
        tasks.spawn(async move {
            let loaded = mc::load(&st, false).await?;
            mc::read(&st, &loaded.target, &Read::Version)
                .await
                .map(|_| ())
        });
    }
    while let Some(r) = tasks.join_next().await {
        assert!(r.unwrap().is_err());
    }
    let sent = fake.seen().len();
    assert!(
        (1..=mc::http::MAX_CONCURRENT).contains(&sent),
        "{sent} reached Mailcow"
    );
    // Afterwards nothing is sent with the refused saved key.
    fake.clear_seen();
    let r = c.get(&format!("{BASE}/overview")).await;
    assert_eq!(r.code(), "mailcow_key_refused");
    assert!(fake.seen().is_empty());
}

/// A request made ready before Mailcow refused the saved key, but started
/// after it, is not sent either; a Test the key passes lets requests out again.
#[tokio::test]
async fn a_request_prepared_before_the_refusal_is_not_sent_after_it() {
    use wemailit_server::mailcow::client::Read;
    use wemailit_server::mailcow::{self as mc, MailcowError};
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, false).await;
    let first = mc::load(&s.state, false).await.unwrap();
    let second = mc::load(&s.state, false).await.unwrap();
    fake.trouble(|t| t.refuse_all = true);
    fake.clear_seen();
    for loaded in [&first, &second] {
        let r = mc::read(&s.state, &loaded.target, &Read::Version).await;
        assert!(matches!(r, Err(MailcowError::KeyRefused(_))), "{r:?}");
    }
    assert_eq!(fake.seen().len(), 1, "{:?}", fake.seen());

    fake.trouble(|t| t.refuse_all = false);
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": fake.address(), "keySource": "saved" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let loaded = mc::load(&s.state, false).await.unwrap();
    mc::read(&s.state, &loaded.target, &Read::Version)
        .await
        .unwrap();
}

#[tokio::test]
async fn quotas_setup_keys_and_long_aliases_are_handled_safely() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    // The First Time Setup key goes only to the Mail Server's own address,
    // port included.
    fake.clear_seen();
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": "https://127.0.0.1:1", "keySource": "setup" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["keySource"]);
    assert!(fake.seen().is_empty());
    let r = c
        .post(
            &format!("{BASE}/test"),
            &json!({ "address": fake.address(), "keySource": "setup" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    connect(&mut c, &fake, RW_KEY, true).await;
    // A quota below 1 MiB is refused before anything is sent.
    fake.clear_seen();
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "ravi", "domain": "example.com", "name": "Ravi Patel",
                     "quotaMib": 0, "addPerson": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["quotaMib"]);
    let r = c
        .put(
            &format!("{BASE}/mailboxes/lee.chen@example.com"),
            &json!({ "quotaMib": 0 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["quotaMib"]);
    assert!(fake.seen().is_empty());

    // An alias with 400 targets (far past 8000 characters) is sent back whole
    // when it is turned off.
    let long: Vec<String> = (0..400)
        .map(|i| format!("member{i:03}.with.a.long.name@example.com"))
        .collect();
    let long = long.join(",");
    assert!(long.len() > 8000);
    fake.add_alias(
        json!({ "id": 4, "address": "everyone@example.com", "goto": long, "active": "1" }),
    );
    fake.clear_seen();
    let r = c
        .post(
            &format!("{BASE}/aliases/4/state"),
            &json!({ "active": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let edit = fake
        .seen()
        .into_iter()
        .find(|x| x.path == "/api/v1/edit/alias")
        .unwrap();
    assert_eq!(edit.body["attr"]["goto"], long.as_str());
    // Targets WeMailIt cannot read exactly are never written back.
    fake.add_alias(json!({ "id": 5, "address": "odd@example.com",
                           "goto": ["a@example.com"], "active": "1" }));
    fake.add_alias(json!({ "id": 6, "address": "rtl@example.com",
                           "goto": "a@example.com,\u{202E}b@example.com", "active": "1" }));
    fake.clear_seen();
    for id in [5, 6] {
        let r = c
            .post(
                &format!("{BASE}/aliases/{id}/state"),
                &json!({ "active": false }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{id}: {}", r.body);
        let r = c
            .put(
                &format!("{BASE}/aliases/{id}"),
                &json!({ "goto": ["a@example.com"] }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{id}: {}", r.body);
    }
    assert!(!fake.seen().iter().any(|x| x.method == "POST"));
    assert_nothing_deleted(&fake);
}

// ---------------------------------------------------------------------------
// Code review pass
// ---------------------------------------------------------------------------

fn row(list: &Value, address: &str) -> Value {
    list["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["address"] == address)
        .cloned()
        .unwrap()
}

async fn link_answer(c: &mut Client<'_>, mailbox: &str, block: bool) -> Value {
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{mailbox}/password-link"),
            &json!({ "blockSignIn": block }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

fn entries(changes: &Value, action: &str) -> Vec<Value> {
    changes["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == action)
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_new_link_carries_a_block_wemailit_set_and_never_an_administrators() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let mut p = s.client();
    let lee = "lee.chen@example.com";

    // A second Reset Password link: the first blocked sign-in, so the newest
    // one carries that block and lifts it when used.
    let first = link_answer(&mut c, lee, true).await;
    assert_eq!(first["blockedSignIn"], true);
    assert_eq!(first["staysBlocked"], false);
    let list = c.get(&format!("{BASE}/mailboxes")).await.json();
    assert_eq!(row(&list, lee)["blockedForLink"], true);
    let second = link_answer(&mut c, lee, false).await;
    assert_eq!(second["blockedSignIn"], true, "{second}");
    assert_eq!(second["staysBlocked"], false);
    let first = first["linkToken"].as_str().unwrap();
    let second = second["linkToken"].as_str().unwrap();
    assert_eq!(check(&mut p, first).await, StatusCode::NOT_FOUND);
    let r = set_with(&mut p, second, "Lee-New-Pa55phrase-Harbor").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(fake.active(lee), 1, "the newest link lifted the block");
    let list = c.get(&format!("{BASE}/mailboxes")).await.json();
    assert_eq!(row(&list, lee)["blockedForLink"], false);

    // A lost Add Mailbox link: Reset Password makes a new one that still
    // lifts the block Add Mailbox set.
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "ravi", "domain": "example.com", "name": "Ravi Patel",
                     "quotaMib": 1024, "addPerson": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let ravi = "ravi@example.com";
    assert_eq!(fake.active(ravi), 2);
    let again = link_answer(&mut c, ravi, false).await;
    assert_eq!(again["blockedSignIn"], true, "{again}");
    let token = again["linkToken"].as_str().unwrap();
    let r = set_with(&mut p, token, "Ravi-New-Pa55phrase-Delta").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(fake.active(ravi), 1);

    // Try Again after the block's answer was lost: the block was made, and
    // the link made on Try Again carries it.
    fake.trouble(|t| t.lose_next_answer = true);
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/password-link"),
            &json!({ "blockSignIn": true }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_GATEWAY, "mailcow_outcome_unknown"),
        "{}",
        r.body
    );
    assert_eq!(fake.active(lee), 2);
    let retry = link_answer(&mut c, lee, true).await;
    assert_eq!(retry["blockedSignIn"], true, "{retry}");
    assert_eq!(retry["staysBlocked"], false);
    let token = retry["linkToken"].as_str().unwrap();
    let r = set_with(&mut p, token, "Lee-Other-Pa55phrase-Cove").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(fake.active(lee), 1);

    // An administrator's Block Sign-In in between: the block is theirs, and
    // no link made afterwards lifts it, whatever was ticked.
    link_answer(&mut c, lee, true).await;
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/state"),
            &json!({ "state": "sign_in_blocked" }),
        )
        .await;
    assert_eq!(r.json()["result"], "already", "{}", r.body);
    let list = c.get(&format!("{BASE}/mailboxes")).await.json();
    assert_eq!(row(&list, lee)["blockedForLink"], false);
    for block in [true, false] {
        let a = link_answer(&mut c, lee, block).await;
        assert_eq!(a["blockedSignIn"], false, "{a}");
        assert_eq!(a["staysBlocked"], true, "{a}");
    }
    let a = link_answer(&mut c, lee, true).await;
    let token = a["linkToken"].as_str().unwrap();
    let r = set_with(&mut p, token, "Lee-Third-Pa55phrase-Moor").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        fake.active(lee),
        2,
        "an administrator's block is never lifted"
    );
    // The audit says the same as the answers.
    let changes = c.get(&format!("{BASE}/changes")).await.json();
    let links = entries(&changes, "mailcow.mailbox.password_link");
    assert!(links
        .iter()
        .any(|e| e["details"]["staysBlocked"] == true && e["details"]["blockedSignIn"] == false));
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn add_mailbox_try_again_after_a_lost_answer_is_not_added_twice() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let body = json!({ "localPart": "ravi", "domain": "example.com", "name": "Ravi Patel",
                       "quotaMib": 1024, "addPerson": false });
    fake.clear_seen();
    fake.trouble(|t| t.lose_next_answer = true);
    let r = c.post(&format!("{BASE}/mailboxes"), &body).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    assert_eq!(fake.active("ravi@example.com"), 2, "Mailcow made it");
    // Try Again reads first and finds it. The link sets the password of a
    // mailbox that exists, so it asks as Reset Password does.
    s.signed_in_long_ago();
    let r = c.post(&format!("{BASE}/mailboxes"), &body).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c.post(&format!("{BASE}/mailboxes"), &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["linkToken"].as_str().unwrap().len(), 43);
    let adds = fake
        .seen()
        .iter()
        .filter(|x| x.path == "/api/v1/add/mailbox")
        .count();
    assert_eq!(adds, 1, "added once");
    let changes = c.get(&format!("{BASE}/changes")).await.json();
    let added = entries(&changes, "mailcow.mailbox.added");
    assert!(added
        .iter()
        .any(|e| e["details"]["foundOnTryAgain"] == true && e["details"]["result"] == "done"));
    assert!(added.iter().any(|e| e["details"]["result"] == "unknown"));
    // The link lifts the block Add Mailbox set.
    let mut p = s.client();
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    let r = set_with(&mut p, &token, "Ravi-New-Pa55phrase-Delta").await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(fake.active("ravi@example.com"), 1);
    // A mailbox that was there before is never taken for one WeMailIt added.
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "dana", "domain": "example.com", "name": "Dana",
                     "quotaMib": 1024, "addPerson": false }),
        )
        .await;
    assert_eq!(r.code(), "mailcow_refused", "{}", r.body);
    assert_eq!(fake.active("dana@example.com"), 1);
    // Not even one whose sign-in is blocked, when the answer is lost each time
    // (security review H1).
    s.signed_in_long_ago();
    let r = c
        .post(
            &format!("{BASE}/mailboxes/dana@example.com/state"),
            &json!({ "state": "sign_in_blocked" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..2 {
        let r = c
            .post(
                &format!("{BASE}/mailboxes"),
                &json!({ "localPart": "dana", "domain": "example.com", "name": "Dana",
                         "quotaMib": 1024, "addPerson": false }),
            )
            .await;
        assert_eq!(r.code(), "mailcow_refused", "{}", r.body);
        assert!(r.json()["linkToken"].is_null());
    }
    let marked: i64 = s.dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM mailcow_link_blocks WHERE mailbox = 'dana@example.com'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(marked, 0);
    // Each refused try is in the audit log.
    let refused: i64 = s.dir.sql(|c| {
        c.query_row(
            "SELECT count(*) FROM audit_log WHERE action = 'mailcow.mailbox.added'
              AND details LIKE '%dana@example.com%' AND details LIKE '%refused%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(refused, 3);
    // Mailcow's own rule for a local part: no plus sign.
    let r = c
        .post(
            &format!("{BASE}/mailboxes"),
            &json!({ "localPart": "a+b", "domain": "example.com", "name": "X",
                     "quotaMib": 1, "addPerson": false }),
        )
        .await;
    assert_eq!(r.field_errors(), ["localPart"], "{}", r.body);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn changes_are_applied_or_refused_never_dropped() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let lee = "lee.chen@example.com";

    // A discard alias edited to addresses really goes to the addresses.
    fake.add_alias(json!({ "id": 4, "address": "void@example.com",
                           "goto": "null@localhost", "active": "1" }));
    let r = c
        .put(
            &format!("{BASE}/aliases/4"),
            &json!({ "goto": ["dana@example.com"] }),
        )
        .await;
    assert_eq!(r.json()["result"], "done", "{}", r.body);
    assert_eq!(fake.alias(4)["goto"], "dana@example.com");
    // Back to a special target.
    let r = c
        .put(
            &format!("{BASE}/aliases/4"),
            &json!({ "special": "learn_spam" }),
        )
        .await;
    assert_eq!(r.json()["result"], "done", "{}", r.body);
    assert_eq!(fake.alias(4)["goto"], "spam@localhost");
    // Both at once would be dropped by Mailcow: refused before sending.
    fake.clear_seen();
    let r = c
        .put(
            &format!("{BASE}/aliases/4"),
            &json!({ "special": "discard", "goto": ["dana@example.com"] }),
        )
        .await;
    assert_eq!(r.field_errors(), ["goto"], "{}", r.body);
    assert!(!fake.seen().iter().any(|x| x.method == "POST"));

    // Quota and access settings land in Mailcow as sent.
    let r = c
        .put(
            &format!("{BASE}/mailboxes/{lee}"),
            &json!({ "quotaMib": 2048 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.mailbox(lee)["quota"], 2048_i64 * 1024 * 1024);
    let r = c
        .put(
            &format!("{BASE}/mailboxes/{lee}/protocols"),
            &json!({ "imap": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.mailbox(lee)["attributes"]["imap_access"], "0");
    assert_eq!(
        fake.mailbox(lee)["attributes"]["smtp_access"],
        "1",
        "untouched"
    );
    // A setting this Mailcow does not report is refused, not sent.
    fake.state.lock().unwrap().mailboxes.get_mut(lee).unwrap()["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("eas_access");
    fake.clear_seen();
    let r = c
        .put(
            &format!("{BASE}/mailboxes/{lee}/protocols"),
            &json!({ "eas": true }),
        )
        .await;
    assert_eq!(r.field_errors(), ["eas"], "{}", r.body);
    assert!(!fake.seen().iter().any(|x| x.method == "POST"));

    // Turning an app password off keeps it, and keeps its name.
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/app-passwords/7/state"),
            &json!({ "active": false }),
        )
        .await;
    assert_eq!(r.json()["result"], "done", "{}", r.body);
    let seven = fake
        .app_passwords()
        .into_iter()
        .find(|p| p["id"] == 7)
        .expect("still there");
    assert_eq!(seven["active"], "0");
    assert_eq!(seven["name"], "Phone Mail App");
    // A name WeMailIt could not read whole is never written back.
    fake.state.lock().unwrap().app_passwords.push(json!({
        "id": 9, "name": "N".repeat(300), "imap_access": 1, "active": "1",
        "created": "2026-09-02 10:00:00"
    }));
    fake.clear_seen();
    let r = c
        .post(
            &format!("{BASE}/mailboxes/{lee}/app-passwords/9/state"),
            &json!({ "active": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(!fake.seen().iter().any(|x| x.method == "POST"));
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn answers_are_told_apart_and_every_attempt_is_recorded() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    // A Save that did not save is recorded.
    c.confirm_password(ADMIN_PASSWORD).await;
    let r = c
        .put(
            &format!("{BASE}/connection"),
            &connection(&fake, RO_KEY, true),
        )
        .await;
    assert_eq!(r.code(), "mailcow_read_only_key", "{}", r.body);
    connect(&mut c, &fake, RW_KEY, true).await;
    let changes = c.get(&format!("{BASE}/changes")).await.json();
    let saved = entries(&changes, "mailcow.connection.saved");
    assert!(
        saved.iter().any(|e| e["details"]["result"] != "done"),
        "{changes}"
    );
    assert!(saved.iter().any(|e| e["details"]["result"] == "done"));

    let path = format!("{BASE}/mailboxes/lee.chen@example.com/state");
    // A 403 without Mailcow's read-only message is a refusal, and the key is
    // not taken for read-only.
    fake.trouble(|t| t.next_write_status = Some(403));
    let r = c.post(&path, &json!({ "state": "sign_in_blocked" })).await;
    assert_eq!(r.code(), "mailcow_refused", "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().contains("HTTP 403"));
    let st = c.get(BASE).await.json();
    assert_eq!(st["connection"]["keyAccess"], "read_write");
    assert_eq!(st["connection"]["changesAllowed"], true);
    // An answer with only a warning is not a success: the outcome is unknown.
    fake.trouble(|t| {
        t.next_write = Some(json!([{ "type": "warning", "msg": ["something"] }]));
    });
    let r = c.post(&path, &json!({ "state": "sign_in_blocked" })).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    assert_nothing_deleted(&fake);
}

#[tokio::test]
async fn a_page_with_one_failed_item_still_loads_and_marks_it() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, false).await;
    fake.trouble(|t| t.fail_get = Some("/api/v1/get/quarantine/11".into()));
    let r = c.get(&format!("{BASE}/quarantine")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["incomplete"], true, "{v}");
    assert_eq!(v["items"][0]["reasonsFailed"], true);
    assert_eq!(v["items"][0]["reasons"], Value::Null);
    fake.trouble(|t| t.fail_get = Some("/api/v1/get/dkim/example.com".into()));
    let r = c.get(&format!("{BASE}/domains")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["incomplete"], true, "{v}");
    assert_eq!(v["domains"][0]["dkimFailed"], true);
    // Try Again once it works.
    fake.trouble(|t| t.fail_get = None);
    let v = c.get(&format!("{BASE}/quarantine")).await.json();
    assert_eq!(v["incomplete"], false);
    assert_eq!(v["items"][0]["reasonsFailed"], false);
    // A mailbox WeMailIt cannot show is counted, not silently dropped.
    fake.state.lock().unwrap().mailboxes.insert(
        "zz-odd".into(),
        json!({ "username": "not an address", "active": 1 }),
    );
    let v = c.get(&format!("{BASE}/mailboxes")).await.json();
    assert_eq!(v["skipped"], 1, "{v}");
    assert_nothing_deleted(&fake);
}

// ---------------------------------------------------------------------------
// People through the adapter (`mailcow::people::PeopleMailcow`): the People
// routes reach this client, its gate and its link rules.
// ---------------------------------------------------------------------------

const LEE: &str = "lee.chen@example.com";
const INTERN: &str = "old.intern@example.com";
const NOBODY: &str = "nobody@example.com";
/// A person whose mailbox Mailcow already has blocked (`active: 2`).
const PRIYA: &str = "priya.nair@example.com";

fn pid(email: &str) -> String {
    format!("u-{}", email.replace(['@', '.'], "-"))
}

async fn people_block(c: &mut Client<'_>, email: &str, sign_in: bool) -> common::Res {
    c.post(
        &format!("/api/v1/admin/people/{}/block", pid(email)),
        &json!({ "blockSignIn": sign_in, "blockMailcow": true }),
    )
    .await
}

async fn people_mailcow(c: &mut Client<'_>, email: &str, what: &str) -> common::Res {
    c.post(
        &format!("/api/v1/admin/people/{}/mailcow/{what}", pid(email)),
        &json!({}),
    )
    .await
}

fn mailcow_sign_in(s: &TestServer, email: &str) -> String {
    let email = email.to_owned();
    s.dir.sql(move |c| {
        c.query_row(
            "SELECT p.mailcow_sign_in FROM person_states p JOIN users u ON u.id = p.user_id
              WHERE u.email = ?1",
            wemailit_sql::params![email],
            |r| r.get(0),
        )
        .unwrap()
    })
}

fn people_row<'a>(list: &'a Value, email: &str) -> &'a Value {
    list["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == email)
        .unwrap()
}

/// Block Person with the Mailcow box in every state of the connection saved on
/// Administration · Mailcow: refused with this module's codes while changes
/// are not allowed (nothing reaches Mailcow); with changes allowed, done,
/// failed (nothing sent, turned off, no such mailbox, refused key) or not
/// known (the answer was lost), each recorded once by People.
#[tokio::test]
async fn people_block_in_mailcow_in_each_state() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    for who in [LEE, INTERN, NOBODY, PRIYA] {
        s.add_user(who, USER_PASSWORD).await;
    }
    let mut c = admin(&s).await;

    // Not set up: People says so, and the Mailcow block alone is refused.
    let v = c.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "not_set_up");
    assert_eq!(v["mailcow"]["canBlock"], false);
    assert!(v["sync"].is_null());
    let r = people_block(&mut c, LEE, false).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "mailcow_not_set_up")
    );
    // With WeMailIt sign-in too, Mailcow never stops the WeMailIt block.
    let v = people_block(&mut c, PRIYA, true).await.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true, "{v}");
    assert_eq!(v["outcome"]["mailcow"], "failed");
    assert_eq!(v["outcome"]["mailcowFailure"], "not_set_up");

    // Read-only key, then changes off: read, never changed.
    for (key, changes, code) in [
        (RO_KEY, false, "mailcow_read_only_key"),
        (RW_KEY, false, "mailcow_changes_off"),
    ] {
        connect(&mut c, &fake, key, changes).await;
        let v = c.get("/api/v1/admin/people").await.json();
        assert_eq!(v["mailcow"]["state"], "read_only", "{v}");
        assert_eq!(v["mailcow"]["canBlock"], false);
        assert_eq!(people_row(&v, INTERN)["mailbox"], "turned_off");
        assert_eq!(people_row(&v, NOBODY)["mailbox"], "no_such_mailbox");
        fake.clear_seen();
        let r = people_block(&mut c, LEE, false).await;
        assert_eq!((r.status, r.code().as_str()), (StatusCode::CONFLICT, code));
        // Priya is blocked in WeMailIt already: the Mailcow half is asked again
        // and reported not done, with its reason.
        let v = people_block(&mut c, PRIYA, true).await.json();
        assert_eq!(v["outcome"]["signedInBlocked"], false, "{v}");
        assert_eq!(v["outcome"]["mailcow"], "failed");
        assert_eq!(v["outcome"]["mailcowFailure"], "read_only");
        assert!(no_change_sent(&fake), "{:?}", fake.seen());
    }
    assert_eq!(fake.active(PRIYA), 2, "never changed");

    // Changes allowed: done, and recorded once (by People).
    connect(&mut c, &fake, RW_KEY, true).await;
    let v = c.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "changes_allowed");
    assert_eq!(v["mailcow"]["canBlock"], true);
    let r = people_block(&mut c, LEE, true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["mailcow"], "done");
    assert_eq!(v["detail"]["person"]["mailbox"], "sign_in_blocked");
    assert_eq!(fake.active(LEE), 2);
    // Priya's, then Lee's.
    assert_eq!(audit_count(&s, "person.blocked"), 2);
    assert_eq!(audit_count(&s, "person.mailcow_blocked"), 1);
    assert_eq!(audit_count(&s, "mailcow.mailbox.sign_in_blocked"), 0);

    // Allow, then the answer of the next block is lost: not known.
    let r = people_mailcow(&mut c, LEE, "allow").await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
    assert_eq!(fake.active(LEE), 1);
    assert_eq!(audit_count(&s, "person.mailcow_allowed"), 1);
    fake.trouble(|t| t.lose_next_answer = true);
    let v = people_mailcow(&mut c, LEE, "block").await.json();
    assert_eq!(v["outcome"]["mailcow"], "unknown", "{v}");
    assert_eq!(v["outcome"]["mailcowFailure"], "not_answering");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_pending");
    assert_eq!(fake.active(LEE), 2, "the lost change was made");
    assert_eq!(audit_count(&s, "person.mailcow_block_unknown"), 1);

    // Nothing sent (the read before the change failed): a definite failure.
    let r = people_mailcow(&mut c, LEE, "allow").await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
    fake.trouble(|t| t.fail_get = Some(format!("/api/v1/get/mailbox/{LEE}")));
    let v = people_mailcow(&mut c, LEE, "block").await.json();
    fake.trouble(|t| t.fail_get = None);
    assert_eq!(v["outcome"]["mailcow"], "failed", "{v}");
    assert_eq!(v["outcome"]["mailcowFailure"], "unreachable");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_failed");
    assert_eq!(fake.active(LEE), 1);

    // A turned-off mailbox is left alone; no such mailbox.
    for (who, failure) in [(INTERN, "turned_off"), (NOBODY, "no_such_mailbox")] {
        fake.clear_seen();
        let v = people_mailcow(&mut c, who, "block").await.json();
        assert_eq!(v["outcome"]["mailcow"], "failed", "{v}");
        assert_eq!(v["outcome"]["mailcowFailure"], failure);
        assert!(
            fake.seen().iter().all(|r| !r.path.contains("/edit/")),
            "{:?}",
            fake.seen()
        );
    }
    assert_eq!(fake.active(INTERN), 0);

    // Mailcow refuses the key: key_refused, then People cannot block at all.
    fake.trouble(|t| t.refuse_all = true);
    let v = people_mailcow(&mut c, LEE, "block").await.json();
    assert_eq!(v["outcome"]["mailcowFailure"], "key_refused", "{v}");
    // The answer of the request in which the key was refused already shows it.
    assert_eq!(v["mailcow"]["state"], "key_refused", "{v}");
    assert_eq!(v["mailcow"]["canBlock"], false);
    let v = c.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "key_refused");
    assert_eq!(v["mailcow"]["canBlock"], false);
    let r = people_block(&mut c, LEE, false).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "mailcow_key_refused")
    );
    assert_nothing_deleted(&fake);
}

/// Taking somebody's access away, and giving it back, never asks Confirm It Is
/// You, however long ago the administrator signed in.
#[tokio::test]
async fn people_mailcow_changes_ask_no_confirmation() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    s.add_user(LEE, USER_PASSWORD).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    s.signed_in_long_ago();
    let r = people_block(&mut c, LEE, true).await;
    assert_eq!(r.json()["outcome"]["signedInBlocked"], true, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
    let r = people_mailcow(&mut c, LEE, "allow").await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
}

/// Block Person withdraws the mailbox's open Reset Password links in its own
/// transaction: with the Mailcow box (`sign_in_blocked`), and without it
/// (`person_blocked`: a blocked person cannot set a mailbox password through
/// an older link).
#[tokio::test]
async fn people_block_withdraws_open_reset_links() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    s.add_user(LEE, USER_PASSWORD).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let token = make_link(&mut c, LEE, false).await;
    let mut p = s.client();
    assert_eq!(check(&mut p, &token).await, StatusCode::OK);
    // WeMailIt sign-in only: nothing reaches Mailcow, the link goes.
    fake.clear_seen();
    let r = c
        .post(
            &format!("/api/v1/admin/people/{}/block", pid(LEE)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.json()["outcome"]["mailcow"], "not_asked", "{}", r.body);
    assert!(no_change_sent(&fake), "{:?}", fake.seen());
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    assert_eq!(withdrawn_reason(&s, LEE), ["person_blocked"]);
    assert_eq!(fake.active(LEE), 1);
    // With the Mailcow box.
    let r = c
        .post(
            &format!("/api/v1/admin/people/{}/unblock", pid(LEE)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let token = make_link(&mut c, LEE, false).await;
    assert_eq!(check(&mut p, &token).await, StatusCode::OK);
    let r = people_block(&mut c, LEE, true).await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
    assert_eq!(check(&mut p, &token).await, StatusCode::NOT_FOUND);
    assert_eq!(
        withdrawn_reason(&s, LEE),
        ["person_blocked", "sign_in_blocked"]
    );
    assert_eq!(
        audit_count(&s, "mailcow.mailbox.password_link_withdrawn"),
        2
    );
    assert_eq!(fake.active(LEE), 2);
}

/// Nothing but reads reached Mailcow since `clear_seen`.
fn no_change_sent(fake: &FakeMailcow) -> bool {
    fake.seen().iter().all(|r| r.method == "GET")
}

/// Why each of the mailbox's links was withdrawn, in name order.
fn withdrawn_reason(s: &TestServer, mailbox: &str) -> Vec<String> {
    let mailbox = mailbox.to_owned();
    s.dir.sql(move |c| {
        c.query_map(
            "SELECT withdrawn_reason FROM mailcow_password_links
              WHERE mailbox = ?1 AND withdrawn_reason IS NOT NULL ORDER BY withdrawn_reason",
            wemailit_sql::params![mailbox],
            |r| r.get(0),
        )
        .unwrap()
    })
}

/// Waits (at most 15 s) until the audit log has `n` rows with this action.
async fn wait_for_rows(s: &TestServer, action: &str, n: i64) {
    for _ in 0..300 {
        if audit_count(s, action) >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("fewer than {n} {action} rows");
}

/// Sends `path` and drops the request as soon as Mailcow is contacted (as
/// when the administrator's connection drops).
async fn drop_once_asked(c: &mut Client<'_>, fake: &FakeMailcow, path: &str, body: &Value) {
    fake.clear_seen();
    tokio::select! {
        r = c.post(path, body) => panic!("answered: {}", r.body),
        () = async {
            while fake.seen().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        } => {}
    }
}

/// The request is cut off after Block Person committed and while Mailcow is
/// asked: the change is its own task, so it still finishes, records its
/// outcome once, and a 401 in it still counts for the refused-key guard.
#[tokio::test]
async fn a_people_change_cut_off_while_mailcow_is_asked_still_records_the_outcome() {
    let fake = FakeMailcow::start().await;
    let s = ready(&fake).await;
    s.add_user(LEE, USER_PASSWORD).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    fake.trouble(|t| t.slow = Some(std::time::Duration::from_millis(500)));
    let path = format!("/api/v1/admin/people/{}/block", pid(LEE));
    let body = json!({ "blockSignIn": true, "blockMailcow": true });
    drop_once_asked(&mut c, &fake, &path, &body).await;
    // The request future is dropped here.
    wait_for_rows(&s, "person.mailcow_blocked", 1).await;
    assert_eq!(mailcow_sign_in(&s, LEE), "blocked");
    assert_eq!(audit_count(&s, "person.blocked"), 1);
    assert_eq!(audit_count(&s, "person.mailcow_blocked"), 1);
    assert_eq!(audit_count(&s, "person.mailcow_block_unknown"), 0);
    assert_eq!(fake.active(LEE), 2);

    // A 401 while the request is gone: the key is marked refused all the same.
    fake.trouble(|t| t.refuse_all = true);
    let allow = format!("/api/v1/admin/people/{}/mailcow/allow", pid(LEE));
    drop_once_asked(&mut c, &fake, &allow, &json!({})).await;
    assert_eq!(audit_count(&s, "person.mailcow_allow_asked"), 1);
    wait_for_rows(&s, "person.mailcow_allow_failed", 1).await;
    fake.trouble(|t| {
        t.refuse_all = false;
        t.slow = None;
    });
    let v = c.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "key_refused", "{v}");
    assert_eq!(mailcow_sign_in(&s, LEE), "allow_failed");
    assert_eq!(fake.active(LEE), 2);
    assert!(
        s.state
            .finish_mailcow_changes(std::time::Duration::from_secs(5))
            .await
    );
}

/// Another change of the same mailbox holds its lock past the request's
/// budget: the answer says "running", and the outcome is recorded when the
/// change gets its turn.
#[tokio::test]
async fn a_change_still_running_answers_running_and_records_later() {
    let fake = FakeMailcow::start().await;
    let s = set_up(
        &fake,
        fake.server_with_limits(wemailit_server::mailcow_control::MailcowLimits {
            call: std::time::Duration::from_secs(1),
            request: std::time::Duration::from_secs(1),
        }),
    )
    .await;
    s.add_user(LEE, USER_PASSWORD).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let held = s
        .state
        .mailcow()
        .lock_mailbox_until(
            LEE,
            tokio::time::Instant::now() + std::time::Duration::from_secs(1),
        )
        .await
        .unwrap();
    let v = people_mailcow(&mut c, LEE, "block").await.json();
    assert_eq!(v["outcome"]["mailcow"], "running", "{v}");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_pending");
    assert_eq!(audit_count(&s, "person.mailcow_block_asked"), 1);
    drop(held);
    wait_for_rows(&s, "person.mailcow_blocked", 1).await;
    assert_eq!(mailcow_sign_in(&s, LEE), "blocked");
    assert_eq!(fake.active(LEE), 2);
}

/// A Mailcow mailbox whose username differs from the person's address only in
/// case is their mailbox: listed with them (not as a mailbox without an
/// account), and blocked through People.
#[tokio::test]
async fn a_mixed_case_mailbox_matches_its_person() {
    const MIXED: &str = "Mixed.Case@example.com";
    const PERSON: &str = "mixed.case@example.com";
    let fake = FakeMailcow::start().await;
    fake.add_mailbox(MIXED, "Mixed Case");
    let s = ready(&fake).await;
    s.add_user(PERSON, USER_PASSWORD).await;
    let mut c = admin(&s).await;
    connect(&mut c, &fake, RW_KEY, true).await;
    let v = c.get("/api/v1/admin/people").await.json();
    assert_eq!(people_row(&v, PERSON)["mailbox"], "not_linked", "{v}");
    assert!(
        v["sync"]["withoutAccount"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| !m["address"].as_str().unwrap().eq_ignore_ascii_case(PERSON)),
        "{v}"
    );
    let v = people_block(&mut c, PERSON, true).await.json();
    assert_eq!(v["outcome"]["mailcow"], "done", "{v}");
    assert_eq!(v["detail"]["person"]["mailbox"], "sign_in_blocked");
    assert_eq!(fake.active(MIXED), 2);
}
