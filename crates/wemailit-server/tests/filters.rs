//! The Filters routes (`GET`/`PUT /api/v1/mail/accounts/{accountId}/filters`)
//! against the engine's fake IMAP server and its fake ManageSieve server, both
//! on 127.0.0.1 (nothing reaches the internet). The engine is told the fake
//! ManageSieve's port through the test-only `TestHooks::with_sieve_port`; the
//! connect policy is the production one (the sieve is allowed only on the
//! account's own mail host, the IMAP entry the administrator set).

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeManageSieve};
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;

struct Fakes {
    _imap: FakeImap,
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
    (Fakes { _imap: imap, sieve }, s)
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
