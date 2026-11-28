//! The Filters routes (`GET`/`PUT /api/v1/mail/accounts/{accountId}/filters`,
//! `POST .../filters/apply`)
//! against the engine's fake IMAP server and its fake ManageSieve server, both
//! on 127.0.0.1 (nothing reaches the internet). The engine is told the fake
//! ManageSieve's port through the test-only `TestHooks::with_sieve_port`; the
//! connect policy is the production one (the sieve is allowed only on the
//! account's own mail host, the IMAP entry the administrator set).

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeManageSieve};
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;

struct Fakes {
    imap: FakeImap,
    sieve: FakeManageSieve,
}

/// Fake IMAP (Ada and Bea) and a fake ManageSieve that accepts Ada only, and a
/// set-up server whose Mail Server is that IMAP server.
async fn start(
    extensions: Option<&str>,
    throttle: Option<&wemailit_server::throttle::Policies>,
) -> (Fakes, TestServer) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_user(BEA, BEA_PASSWORD);
    imap.add_message_with_attachment("INBOX", "<f@example.org>", "Hello", "Hello.");
    let sieve = FakeManageSieve::start(ADA, ADA_PASSWORD, extensions).await;
    let options = MailOptions {
        test_hooks: TestHooks::trust_roots(&[
            imap.certificate_der().to_vec(),
            sieve.certificate_der().to_vec(),
        ])
        .unwrap()
        .with_sieve_port(sieve.port()),
        ..MailOptions::default()
    };
    let mut b = TestServer::builder().mail(options);
    if let Some(p) = throttle {
        b = b.throttle(p);
    }
    let s = b.build();
    s.set_up().await;
    mailfake::point_mail_server(&s, imap.port()).await;
    (Fakes { imap, sieve }, s)
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    (c, id)
}

fn path(account: &str) -> String {
    format!("/api/v1/mail/accounts/{account}/filters")
}

fn receipts_rule() -> Value {
    json!({
        "id": "r1", "name": "Receipts", "enabled": true, "match": "all",
        "conditions": [{ "field": "subject", "op": "contains", "value": "receipt" }],
        "actions": [{ "action": "move_to", "folder": "Receipts" }],
        "stop": false
    })
}

#[tokio::test]
async fn filters_are_read_saved_and_the_previous_script_is_kept() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let r = c.get(&path(&id)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let view = r.json();
    assert_eq!(view["status"], "ready");
    assert_eq!(view["editable"], true);
    assert_eq!(view["version"], "none");
    assert_eq!(view["host"], "127.0.0.1");
    assert_eq!(view["rules"], json!([]));

    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": [receipts_rule()] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["outcome"], "saved", "{saved}");
    assert_eq!(saved["filters"]["rules"][0]["name"], "Receipts");
    assert_eq!(f.sieve.active().as_deref(), Some("wemailit"));
    let v1 = saved["filters"]["version"].as_str().unwrap().to_owned();
    assert_ne!(v1, "none");

    // A second save keeps the first script as `wemailit-previous`.
    let mut second = receipts_rule();
    second["name"] = json!("Receipts And Invoices");
    let r = c
        .put(&path(&id), &json!({ "version": v1, "rules": [second] }))
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let scripts = f.sieve.scripts();
    assert!(String::from_utf8_lossy(&scripts["wemailit-previous"]).contains("Receipts"));
    assert!(String::from_utf8_lossy(&scripts["wemailit"]).contains("Receipts And Invoices"));

    // The old version is now out of date: changed elsewhere, nothing written.
    let before = f.sieve.scripts();
    let r = c
        .put(&path(&id), &json!({ "version": v1, "rules": [] }))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["outcome"], "changed_elsewhere", "{}", r.body);
    assert_eq!(f.sieve.scripts(), before);
    // Nothing was deleted on the server.
    assert!(!f
        .sieve
        .commands()
        .iter()
        .any(|c| c.starts_with("DELETESCRIPT")));
}

#[tokio::test]
async fn rules_made_elsewhere_are_read_only() {
    let (f, s) = start(None, None).await;
    f.sieve.put(
        "roundcube",
        b"require \"fileinto\";\nif header :contains \"subject\" \"x\" { fileinto \"X\"; }\n",
        true,
    );
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["status"], "ready");
    assert_eq!(view["editable"], false);
    assert_eq!(view["madeElsewhere"]["scriptName"], "roundcube");
    assert_eq!(view["madeElsewhere"]["reason"], "not_wemailit");
    let version = view["version"].as_str().unwrap().to_owned();

    let before = f.sieve.scripts();
    let r = c
        .put(
            &path(&id),
            &json!({ "version": version, "rules": [receipts_rule()] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "read_only", "{}", r.body);
    assert_eq!(f.sieve.scripts(), before);
    assert_eq!(f.sieve.active().as_deref(), Some("roundcube"));
}

#[tokio::test]
async fn a_refused_script_and_a_missing_extension_save_nothing() {
    let (f, s) = start(Some("fileinto envelope"), None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut flag = receipts_rule();
    flag["actions"] = json!([{ "action": "flag" }]);
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": [flag] }))
        .await;
    let out = r.json();
    assert_eq!(out["outcome"], "missing_extensions", "{out}");
    assert!(out["missingExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e == "imap4flags"));
    assert!(f.sieve.scripts().is_empty());

    // The server refuses a script (the fake refuses one with BROKEN in it):
    // an outcome without the server's words.
    let mut broken = receipts_rule();
    broken["conditions"][0]["value"] = json!("BROKEN");
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": [broken] }))
        .await;
    let out = r.json();
    assert_eq!(out["outcome"], "not_accepted", "{out}");
    assert!(!r.body.to_lowercase().contains("fake"), "{}", r.body);
    assert!(f.sieve.scripts().is_empty());
}

#[tokio::test]
async fn no_filter_service_is_a_normal_state() {
    // The usual mail fakes: nothing listens on the sieve port.
    let (_fake, s) = mailfake::start().await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let r = c.get(&path(&id)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "unavailable");
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": [] }))
        .await;
    assert_eq!(r.json()["outcome"], "unavailable", "{}", r.body);
}

#[tokio::test]
async fn a_refused_sign_in_is_its_own_state_and_shows_no_password() {
    let (_f, s) = start(None, None).await;
    // The fake accepts Ada only: Bea's sign-in is refused.
    let (mut c, id) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = c.get(&path(&id)).await;
    assert_eq!(r.json()["status"], "sign_in_refused", "{}", r.body);
    assert!(!r.body.contains(BEA_PASSWORD));
}

#[tokio::test]
async fn other_peoples_accounts_are_not_found() {
    let (f, s) = start(None, None).await;
    let (mut a, _) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (_b, b_id) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let commands = f.sieve.commands().len();
    let foreign = a.get(&path(&b_id)).await;
    let absent = a.get(&path("987654321")).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, absent.body);
    let r = a
        .put(&path(&b_id), &json!({ "version": "none", "rules": [] }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        f.sieve.commands().len(),
        commands,
        "nothing was connected to"
    );
}

#[tokio::test]
async fn writes_need_the_csrf_token_and_valid_rules() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let commands = f.sieve.commands().len();

    // A forward to a bad address and a rule without actions: field paths.
    let mut bad = receipts_rule();
    bad["actions"] = json!([{ "action": "forward_to", "address": "not an address" }]);
    let mut empty = receipts_rule();
    empty["id"] = json!("r2");
    empty["actions"] = json!([]);
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": [bad, empty] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let fields: Vec<String> = r.json()["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["field"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        fields.contains(&"rules[0].actions[0]".to_owned()),
        "{fields:?}"
    );
    assert!(
        fields.contains(&"rules[1].actions".to_owned()),
        "{fields:?}"
    );
    assert!(
        !r.body.contains("not an address"),
        "no submitted value is echoed"
    );

    // A version WeMailIt never gave; unknown fields; too many rules.
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "x".repeat(500), "rules": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": [], "extra": 1 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let many: Vec<Value> = (0..501)
        .map(|i| {
            let mut r = receipts_rule();
            r["id"] = json!(format!("r{i}"));
            r
        })
        .collect();
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": many }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "rules");

    // A body over the cap.
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": [], "pad": "x".repeat(1_100_000) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(
        f.sieve.commands().len(),
        commands,
        "nothing was connected to"
    );

    // Without the CSRF token.
    c.csrf = None;
    let r = c
        .send(
            Method::PUT,
            &path(&id),
            Some(&json!({ "version": "none", "rules": [] })),
            &[],
        )
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    assert!(f.sieve.scripts().is_empty());
}

#[tokio::test]
async fn filter_requests_are_rate_limited() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_filters.max = 3;
    let (_f, s) = start(None, Some(&policies)).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    for _ in 0..3 {
        assert_eq!(c.get(&path(&id)).await.status, StatusCode::OK);
    }
    let r = c.get(&path(&id)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": [] }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

#[tokio::test]
async fn the_forward_limit_is_reported() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let rules: Vec<Value> = (0..5)
        .map(|i| {
            let mut r = receipts_rule();
            r["id"] = json!(format!("f{i}"));
            r["actions"] =
                json!([{ "action": "forward_to", "address": format!("x{i}@example.net") }]);
            r
        })
        .collect();
    // More enabled forwards than the server's MAXREDIRECTS (the fake's 4):
    // refused on the fifth, nothing written.
    let r = c
        .put(&path(&id), &json!({ "version": "none", "rules": rules }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let out = r.json();
    assert_eq!(out["fields"][0]["field"], "rules[4].actions[0]", "{out}");
    assert_eq!(out["fields"][0]["code"], "too_many_forwards", "{out}");
    assert!(f.sieve.scripts().is_empty());
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": rules[..4] }),
        )
        .await;
    let out = r.json();
    assert_eq!(out["outcome"], "saved", "{out}");
    assert_eq!(out["filters"]["maxRedirects"], 4, "{out}");
    assert!(out["filters"]["forwardLimit"].is_null(), "{out}");
}

/// The forward entries of the audit log, oldest first: action, actor,
/// whether a client address was recorded, details.
async fn forward_entries(s: &TestServer) -> Vec<(String, String, bool, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, actor, client_ip IS NOT NULL, details FROM audit_log \
                 WHERE action LIKE 'mail.filter_forward_%' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|(a, b, c, d)| (a, b, c, serde_json::from_str(&d).unwrap()))
                .collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn forwards_switched_on_or_off_are_audited() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let forward = |address: &str, enabled: bool| {
        let mut r = receipts_rule();
        r["enabled"] = json!(enabled);
        r["actions"] = json!([{ "action": "forward_to", "address": address }]);
        r
    };
    let mut version = "none".to_owned();
    let mut save = async |rules: Value| {
        let r = c
            .put(&path(&id), &json!({ "version": version, "rules": rules }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let out = r.json();
        if out["outcome"] == "saved" {
            version = out["filters"]["version"].as_str().unwrap().to_owned();
        }
        out["outcome"].as_str().unwrap().to_owned()
    };
    let changes = |entries: &[(String, String, bool, Value)]| {
        entries
            .iter()
            .map(|(action, _, _, d)| {
                (
                    action.clone(),
                    d["change"].as_str().unwrap().to_owned(),
                    d["address"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };

    // Created.
    assert_eq!(save(json!([forward("a@x.example", true)])).await, "saved");
    let entries = forward_entries(&s).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    let (action, actor, has_ip, details) = &entries[0];
    assert_eq!(action, "mail.filter_forward_added");
    assert_eq!(actor, ADA);
    assert!(has_ip);
    assert_eq!(details["account"].to_string(), id);
    assert_eq!(details["method"], "mailbox_login");
    assert_eq!(details["rule"], "r1");
    assert_eq!(details["address"], "a@x.example");

    // Unchanged (another rule added): nothing.
    let mut other = receipts_rule();
    other["id"] = json!("r2");
    assert_eq!(
        save(json!([forward("a@x.example", true), other])).await,
        "saved"
    );
    assert_eq!(forward_entries(&s).await.len(), 1);

    // Address changed; switched off; switched on.
    assert_eq!(save(json!([forward("b@y.example", true)])).await, "saved");
    assert_eq!(save(json!([forward("b@y.example", false)])).await, "saved");
    assert_eq!(save(json!([forward("b@y.example", true)])).await, "saved");
    let entries = forward_entries(&s).await;
    assert_eq!(
        changes(&entries[1..]),
        [
            (
                "mail.filter_forward_added".into(),
                "address_changed".into(),
                "b@y.example".into()
            ),
            (
                "mail.filter_forward_removed".into(),
                "switched_off".into(),
                "b@y.example".into()
            ),
            (
                "mail.filter_forward_added".into(),
                "switched_on".into(),
                "b@y.example".into()
            ),
        ]
    );
    assert_eq!(entries[1].3["previousAddress"], "a@x.example");

    // A save the server refuses writes nothing, so records nothing.
    let mut broken = forward("c@z.example", true);
    broken["conditions"][0]["value"] = json!("BROKEN");
    let scripts = f.sieve.scripts();
    assert_eq!(save(json!([broken])).await, "not_accepted");
    assert_eq!(f.sieve.scripts(), scripts);
    assert_eq!(forward_entries(&s).await.len(), 4);

    // Removed.
    assert_eq!(save(json!([])).await, "saved");
    let entries = forward_entries(&s).await;
    assert_eq!(
        changes(&entries[4..]),
        [(
            "mail.filter_forward_removed".into(),
            "removed".into(),
            "b@y.example".into()
        )]
    );
}

// ------------------------------------------------------------------ apply

fn apply_path(account: &str) -> String {
    format!("/api/v1/mail/accounts/{account}/filters/apply")
}

/// Ada signed in, with her mail synced.
async fn synced_user(s: &TestServer) -> (Client<'_>, String) {
    let (mut c, id) = mailbox_user(s, ADA, ADA_PASSWORD).await;
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{id}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (c, id)
}

#[tokio::test]
async fn apply_counts_then_changes_mail_already_in_inbox() {
    let (f, s) = start(None, None).await;
    f.imap.add_mailbox("Receipts", None);
    f.imap
        .add_message("INBOX", "<r1@example.org>", "Your receipt 1", "One.");
    f.imap
        .add_message("INBOX", "<r2@example.org>", "Your receipt 2", "Two.");
    let (mut c, id) = synced_user(&s).await;
    let sieve_commands = f.sieve.commands().len();

    // Count: two match, nothing changes.
    let mut rule = receipts_rule();
    rule["actions"] = json!([
        { "action": "move_to", "folder": "Receipts" },
        { "action": "mark_read" },
        { "action": "forward_to", "address": "keep@example.net" }
    ]);
    let r = c
        .post(&apply_path(&id), &json!({ "mode": "count", "rule": rule }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let counted = r.json();
    assert_eq!(counted["outcome"], "counted", "{counted}");
    assert_eq!(counted["matched"], 2, "{counted}");
    assert_eq!(counted["total"], 3, "{counted}");
    assert_eq!(counted["changed"], 0, "{counted}");
    assert_eq!(counted["cap"], 1000, "{counted}");
    assert_eq!(counted["notApplied"], json!(["forward_to"]), "{counted}");
    assert!(counted["folderId"].is_string());
    assert_eq!(f.imap.uids("Receipts").len(), 0);

    // Apply: moved and marked read; never forwarded.
    let r = c
        .post(&apply_path(&id), &json!({ "mode": "apply", "rule": rule }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let done = r.json();
    assert_eq!(done["outcome"], "applied", "{done}");
    assert_eq!(done["changed"], 2, "{done}");
    assert_eq!(done["failed"], 0, "{done}");
    assert_eq!(done["remaining"], 0, "{done}");
    let moved = f.imap.uids("Receipts");
    assert_eq!(moved.len(), 2);
    for uid in moved {
        let flags = f.imap.flags("Receipts", uid).unwrap();
        assert!(flags.iter().any(|f| f == "\\Seen"), "{flags:?}");
    }
    assert_eq!(f.imap.uids("INBOX").len(), 1);
    // The filter service is not involved.
    assert_eq!(f.sieve.commands().len(), sieve_commands);
}

#[tokio::test]
async fn apply_reports_what_it_cannot_do_and_changes_nothing() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = synced_user(&s).await;
    let ask = |rule: Value| json!({ "mode": "apply", "rule": rule });

    // A Header cannot be checked on stored mail.
    let mut header = receipts_rule();
    header["conditions"] =
        json!([{ "field": "header", "header": "List-Id", "op": "contains", "value": "x" }]);
    header["actions"] = json!([{ "action": "flag" }]);
    let r = c.post(&apply_path(&id), &ask(header)).await;
    assert_eq!(r.json()["outcome"], "cannot_check", "{}", r.body);
    assert_eq!(r.json()["header"], "List-Id", "{}", r.body);

    // Only forwards: nothing applies to old mail.
    let mut forward = receipts_rule();
    forward["actions"] = json!([{ "action": "forward_to", "address": "a@example.net" }]);
    let r = c.post(&apply_path(&id), &ask(forward)).await;
    assert_eq!(r.json()["outcome"], "nothing_to_apply", "{}", r.body);

    // A folder the account does not have.
    let mut missing = receipts_rule();
    missing["conditions"] = json!([{ "field": "subject", "op": "contains", "value": "Hello" }]);
    let r = c.post(&apply_path(&id), &ask(missing)).await;
    assert_eq!(r.json()["outcome"], "folder_missing", "{}", r.body);
    assert_eq!(r.json()["missingFolder"], "Receipts", "{}", r.body);

    assert!(!f.imap.received("STORE") && !f.imap.received("MOVE"));
    assert_eq!(f.imap.uids("INBOX").len(), 1);
}

#[tokio::test]
async fn apply_is_confined_validated_and_needs_the_csrf_token() {
    let (f, s) = start(None, None).await;
    let (mut a, a_id) = synced_user(&s).await;
    let (_b, b_id) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let body = json!({ "mode": "count", "rule": receipts_rule() });

    // Another person's account: the same 404 as a missing one.
    let foreign = a.post(&apply_path(&b_id), &body).await;
    let absent = a.post(&apply_path("987654321"), &body).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, absent.body);
    let r = a.post(&apply_path("x"), &body).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Invalid rules: field paths under `rule`, no value echoed.
    let mut bad = receipts_rule();
    bad["actions"] = json!([{ "action": "forward_to", "address": "not an address" }]);
    let r = a
        .post(&apply_path(&a_id), &json!({ "mode": "apply", "rule": bad }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        r.json()["fields"][0]["field"],
        "rule.actions[0]",
        "{}",
        r.body
    );
    assert!(!r.body.contains("not an address"));
    let mut empty = receipts_rule();
    empty["conditions"] = json!([]);
    let r = a
        .post(
            &apply_path(&a_id),
            &json!({ "mode": "count", "rule": empty }),
        )
        .await;
    assert_eq!(
        r.json()["fields"][0]["field"],
        "rule.conditions",
        "{}",
        r.body
    );

    // Unknown fields, an unknown mode, no rule, not an object.
    for bad in [
        json!({ "mode": "count", "rule": receipts_rule(), "folderId": "1" }),
        json!({ "mode": "delete", "rule": receipts_rule() }),
        json!({ "mode": "count" }),
        json!([1]),
    ] {
        let r = a.post(&apply_path(&a_id), &bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    // A body over 256 KiB.
    let r = a
        .post(
            &apply_path(&a_id),
            &json!({ "mode": "count", "rule": receipts_rule(), "pad": "x".repeat(300_000) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);

    // Without the CSRF token.
    a.csrf = None;
    let r = a
        .send(
            Method::POST,
            &apply_path(&a_id),
            Some(&json!({ "mode": "apply", "rule": receipts_rule() })),
            &[],
        )
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    assert!(!f.imap.received("MOVE"));
}

#[tokio::test]
async fn apply_requests_are_rate_limited() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_filter_apply.max = 3;
    let (_f, s) = start(None, Some(&policies)).await;
    let (mut c, id) = synced_user(&s).await;
    let body = json!({ "mode": "count", "rule": receipts_rule() });
    for _ in 0..3 {
        let r = c.post(&apply_path(&id), &body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    // Counted first: also a request for an account that is not there.
    let r = c.post(&apply_path("987654321"), &body).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    // Its own limit: reading the filters still works.
    assert_eq!(c.get(&path(&id)).await.status, StatusCode::OK);
}

// ------------------------------------------------- the Mail Server's filter host

/// The `mail.trust_withdrawn` entries' details, oldest first.
async fn trust_entries(s: &TestServer) -> Vec<Value> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT details FROM audit_log WHERE action = 'mail.trust_withdrawn' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|d| serde_json::from_str(&d).unwrap())
                .collect())
        })
        .await
        .unwrap()
}

/// The administrator's separate filter host (Mail Server → Sieve Host): the
/// stored mail passwords would go there, so changing it is a re-pointed mail
/// server: "Confirm It Is You" while Mailbox Login uses the Mail Server, the
/// stored passwords deleted (audited), and the account follows at the next
/// sign-in.
#[tokio::test]
async fn a_new_filter_host_is_handled_like_a_repointed_mail_server() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["host"], "127.0.0.1");
    assert_eq!(view["port"], 4190);
    assert_eq!(view["customServer"], false);
    let imap_port = s
        .state
        .db()
        .call(|c| wemailit_server::store::mail_server(c))
        .await
        .unwrap()
        .map(|m| wemailit_server::mail::mail_server_endpoints(&m).0.port)
        .unwrap();
    let server = |sieve: Option<&str>| {
        let mut body = json!({ "kind": "other", "privateNetwork": true,
            "imap": { "host": "127.0.0.1", "port": imap_port, "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": imap_port, "security": "tls" } });
        if let Some(h) = sieve {
            body["sieveHost"] = json!(h);
        }
        body
    };

    // Needs a fresh "Confirm It Is You".
    let mut admin = s.client();
    assert_eq!(
        admin
            .login(common::ADMIN_EMAIL, common::ADMIN_PASSWORD)
            .await
            .status,
        StatusCode::OK
    );
    let r = admin
        .put(
            "/api/v1/admin/settings/mail-server",
            &server(Some("localhost")),
        )
        .await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    // The IMAP host itself as the filter host is the default: no change.
    let before = trust_entries(&s).await.len();
    admin.confirm_password(common::ADMIN_PASSWORD).await;
    let r = admin
        .put(
            "/api/v1/admin/settings/mail-server",
            &server(Some("127.0.0.1")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(trust_entries(&s).await.len(), before);

    let r = admin
        .put(
            "/api/v1/admin/settings/mail-server",
            &server(Some("localhost")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let entries = trust_entries(&s).await;
    let last = entries.last().unwrap();
    assert_eq!(last["filterServerChanged"], true, "{last}");
    assert_eq!(last["mailServerChanged"], false, "{last}");
    assert!(
        last["mailPasswordsDeleted"].as_u64().unwrap() >= 1,
        "{last}"
    );

    // The stored password is gone: nothing is sent anywhere.
    let commands = f.sieve.commands().len();
    let r = c.get(&path(&id)).await;
    assert_eq!(r.code(), "mail_authentication_failed", "{}", r.body);
    assert_eq!(f.sieve.commands().len(), commands);

    // Signing in again stores the password with the account now pointing at
    // the new filter host (allowed for exactly that host on 4190).
    let (mut c, id2) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    assert_eq!(id2, id, "the same account, not a new one");
    let r = c.get(&path(&id)).await;
    if r.status == StatusCode::OK {
        let view = r.json();
        assert_eq!(view["host"], "localhost", "{view}");
        assert_eq!(view["port"], 4190, "{view}");
        assert_eq!(view["customServer"], true, "{view}");
    } else {
        // Something else listens on this machine's 4190: still not the fake.
        assert_eq!(r.code(), "filter_service_failed", "{}", r.body);
    }
    assert_eq!(f.sieve.commands().len(), commands);
    // The policy allows the filter host on 4190 only.
    let policy = s
        .state
        .db()
        .call(|c| wemailit_server::mail::stored_connect_policy(c))
        .await
        .unwrap();
    let expected = wemailit_core::ConnectPolicy::server()
        .allow_endpoint("127.0.0.1", imap_port, true)
        .unwrap()
        .allow_endpoint("localhost", 4190, true)
        .unwrap();
    assert_eq!(policy, expected);
}

/// The `mail.filter_applied` entries: actor, whether a client address was
/// recorded, details.
async fn apply_entries(s: &TestServer) -> Vec<(String, bool, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT actor, client_ip IS NOT NULL, details FROM audit_log \
                 WHERE action = 'mail.filter_applied' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|(a, b, d)| (a, b, serde_json::from_str(&d).unwrap()))
                .collect())
        })
        .await
        .unwrap()
}

/// An apply that changed mail is audited (a count is not): the person, the
/// account, the kind of change and the counts, never the rule's text or its
/// folder names. An apply also counts as a mail action (`mail_action`).
#[tokio::test]
async fn applies_are_audited_and_count_as_mail_actions() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_action.max = 2;
    let (f, s) = start(None, Some(&policies)).await;
    f.imap.add_mailbox("Secret Projects", None);
    f.imap
        .add_message("INBOX", "<r1@example.org>", "Your receipt 1", "One.");
    let (mut c, id) = synced_user(&s).await;
    let mut rule = receipts_rule();
    rule["conditions"] =
        json!([{ "field": "subject", "op": "contains", "value": "hidden-receipt-text" }]);
    rule["actions"] = json!([{ "action": "move_to", "folder": "Secret Projects" }]);
    let ask = |mode: &str, rule: &Value| json!({ "mode": mode, "rule": rule });

    // Counting: no entry, and not a mail action.
    for _ in 0..3 {
        let r = c.post(&apply_path(&id), &ask("count", &rule)).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    assert_eq!(apply_entries(&s).await.len(), 0);

    // Applying (nothing matches the text): one entry, with counts only.
    let r = c.post(&apply_path(&id), &ask("apply", &rule)).await;
    assert_eq!(r.json()["outcome"], "applied", "{}", r.body);
    let entries = apply_entries(&s).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    let (actor, has_ip, details) = &entries[0];
    assert_eq!(actor, ADA);
    assert!(has_ip);
    assert_eq!(details["account"].to_string(), id);
    assert_eq!(details["method"], "mailbox_login");
    assert_eq!(details["target"], "folder");
    assert_eq!(details["matched"], 0);
    assert_eq!(details["changed"], 0);
    let text = details.to_string();
    assert!(!text.contains("hidden-receipt-text"), "{text}");
    assert!(!text.contains("Secret Projects"), "{text}");

    // Flags only.
    let mut flags = rule.clone();
    flags["conditions"] = json!([{ "field": "subject", "op": "contains", "value": "receipt" }]);
    flags["actions"] = json!([{ "action": "mark_read" }]);
    let r = c.post(&apply_path(&id), &ask("apply", &flags)).await;
    assert_eq!(r.json()["outcome"], "applied", "{}", r.body);
    let entries = apply_entries(&s).await;
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[1].2["target"], "flags_only");
    assert_eq!(entries[1].2["changed"], 1);

    // The mail action limit (2 a minute here) is used up by the two
    // applies: a third is refused, counting still works.
    let r = c.post(&apply_path(&id), &ask("apply", &flags)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    let r = c.post(&apply_path(&id), &ask("count", &flags)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(apply_entries(&s).await.len(), 2);
    assert_eq!(f.imap.uids("Secret Projects").len(), 0);
}

/// Fakes as [`start`], with the engine's time limit for a filter service
/// request.
async fn start_timed(limit: Duration) -> (Fakes, TestServer) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    let sieve = FakeManageSieve::start(ADA, ADA_PASSWORD, None).await;
    let options = MailOptions {
        test_hooks: TestHooks::trust_roots(&[
            imap.certificate_der().to_vec(),
            sieve.certificate_der().to_vec(),
        ])
        .unwrap()
        .with_sieve_port(sieve.port())
        .with_filters_time(limit),
        ..MailOptions::default()
    };
    let s = TestServer::builder().mail(options).build();
    s.set_up().await;
    mailfake::point_mail_server(&s, imap.port()).await;
    (Fakes { imap, sieve }, s)
}

fn forward_rule(address: &str) -> Value {
    let mut r = receipts_rule();
    r["actions"] = json!([{ "action": "forward_to", "address": address }]);
    r
}

/// Waits up to 10 s for a forward entry `action`.
async fn wait_for_forward(s: &TestServer, action: &str) -> Value {
    for _ in 0..200 {
        if let Some((_, _, _, d)) = forward_entries(s)
            .await
            .into_iter()
            .find(|(a, _, _, _)| a == action)
        {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no {action} entry: {:?}", forward_entries(s).await);
}

#[tokio::test]
async fn a_forward_is_recorded_when_the_client_goes_away() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    f.sieve
        .stall(Some(("PUTSCRIPT", Duration::from_millis(1500))));
    let gone = tokio::time::timeout(
        Duration::from_millis(300),
        c.put(
            &path(&id),
            &json!({ "version": "none", "rules": [forward_rule("a@x.example")] }),
        ),
    )
    .await;
    assert!(gone.is_err(), "the save answered before the stall ended");
    let details = wait_for_forward(&s, "mail.filter_forward_added").await;
    assert_eq!(details["address"], "a@x.example");
    f.sieve.stall(None);
}

#[tokio::test]
async fn a_forward_save_that_times_out_is_recorded_as_unknown() {
    let (f, s) = start_timed(Duration::from_secs(1)).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    f.sieve.stall(Some(("PUTSCRIPT", Duration::from_secs(3))));
    let mut off = forward_rule("off@x.example");
    off["id"] = json!("r2");
    off["enabled"] = json!(false);
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "rules": [forward_rule("a@x.example"), off] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT, "{}", r.body);
    let details = wait_for_forward(&s, "mail.filter_forward_unknown").await;
    assert_eq!(details["change"], "outcome_unknown");
    assert_eq!(details["address"], "a@x.example");
    assert_eq!(details["rule"], "r1");
    // Only the forwards that are on.
    let unknown: Vec<_> = forward_entries(&s)
        .await
        .into_iter()
        .filter(|(a, _, _, _)| a == "mail.filter_forward_unknown")
        .collect();
    assert_eq!(unknown.len(), 1, "{unknown:?}");
    f.sieve.stall(None);
}
