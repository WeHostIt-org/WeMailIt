//! The Vacation Reply routes (`GET`/`PUT /api/v1/mail/accounts/{accountId}/vacation`)
//! against the engine's fake IMAP and ManageSieve servers on 127.0.0.1, set
//! up as in `tests/filters.rs`: saving on and off (the text kept), keeping
//! the filter rules, validation and limits, access, CSRF, the shared rate
//! limit, a reply made elsewhere, missing extensions and the audit events.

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
    _imap: FakeImap,
    sieve: FakeManageSieve,
}

async fn start(
    extensions: Option<&str>,
    throttle: Option<&wemailit_server::throttle::Policies>,
) -> (Fakes, TestServer) {
    start_with(extensions, throttle, None).await
}

/// [`start`], with the engine's time limit for a filter service request.
async fn start_with(
    extensions: Option<&str>,
    throttle: Option<&wemailit_server::throttle::Policies>,
    filters_time: Option<Duration>,
) -> (Fakes, TestServer) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_user(BEA, BEA_PASSWORD);
    let sieve = FakeManageSieve::start(ADA, ADA_PASSWORD, extensions).await;
    let mut hooks = TestHooks::trust_roots(&[
        imap.certificate_der().to_vec(),
        sieve.certificate_der().to_vec(),
    ])
    .unwrap()
    .with_sieve_port(sieve.port());
    if let Some(limit) = filters_time {
        hooks = hooks.with_filters_time(limit);
    }
    let options = MailOptions {
        test_hooks: hooks,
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
    format!("/api/v1/mail/accounts/{account}/vacation")
}

fn reply(enabled: bool) -> Value {
    json!({
        "enabled": enabled,
        "startDate": "2026-12-21",
        "endDate": "2027-01-03",
        "subject": "Away until 4 January",
        "message": "Hello,\n\nI am away and read mail from 4 January.\nAda",
        "days": 7,
        "addresses": [ADA],
    })
}

fn body(version: &str, vacation: Value) -> Value {
    let mut b = json!({ "version": version, "timeZone": "Europe/Berlin" });
    b["vacation"] = vacation;
    b
}

fn fields(r: &Value) -> Vec<(String, String)> {
    r["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["field"].as_str().unwrap().to_owned(),
                f["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// The vacation entries of the audit log, oldest first: action, actor,
/// details.
async fn entries(s: &TestServer) -> Vec<(String, String, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, actor, details FROM audit_log \
                 WHERE action LIKE 'mail.vacation_%' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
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

#[tokio::test]
async fn a_reply_is_saved_off_keeps_the_text_and_every_change_is_audited() {
    let (fakes, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["status"], "ready", "{view}");
    assert_eq!(view["editable"], true);
    assert_eq!(view["supported"], true);
    assert_eq!(view["dates"], true);
    assert_eq!(view["version"], "none");
    assert!(view["vacation"].is_null());
    assert_eq!(view["mainAddress"], ADA);
    assert_eq!(view["addresses"], json!([ADA]));
    assert_eq!(view["limits"]["maxSubjectChars"], 150);
    assert_eq!(view["limits"]["maxMessageChars"], 4000);
    assert_eq!(view["limits"]["defaultDays"], 7);

    // On.
    let r = c.put(&path(&id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let out = r.json();
    assert_eq!(out["outcome"], "saved", "{out}");
    let saved = &out["vacation"];
    assert_eq!(saved["vacation"]["enabled"], true);
    assert_eq!(saved["vacation"]["startDate"], "2026-12-21");
    assert_eq!(saved["vacation"]["timeZone"], "Europe/Berlin");
    assert!(saved["code"].as_str().unwrap().contains("vacation :days 7"));
    let script = String::from_utf8_lossy(&fakes.sieve.scripts()["wemailit"]).into_owned();
    assert!(script.contains("currentdate :zone \"+0100\" :value \"ge\" \"date\" \"2026-12-21\""));
    assert_eq!(fakes.sieve.active().as_deref(), Some("wemailit"));
    let v1 = saved["version"].as_str().unwrap().to_owned();

    // Off: the text stays.
    let out = c.put(&path(&id), &body(&v1, reply(false))).await.json();
    assert_eq!(out["outcome"], "saved", "{out}");
    assert_eq!(out["vacation"]["vacation"]["enabled"], false);
    let script = String::from_utf8_lossy(&fakes.sieve.scripts()["wemailit"]).into_owned();
    assert!(script.contains("if allof (false,"));
    assert!(script.contains("I am away and read mail from 4 January."));
    let v2 = out["vacation"]["version"].as_str().unwrap().to_owned();

    // On again, then changed while on.
    let out = c.put(&path(&id), &body(&v2, reply(true))).await.json();
    let v3 = out["vacation"]["version"].as_str().unwrap().to_owned();
    let mut changed = reply(true);
    changed["days"] = json!(3);
    let out = c.put(&path(&id), &body(&v3, changed)).await.json();
    assert_eq!(out["outcome"], "saved", "{out}");

    let audit = entries(&s).await;
    let actions: Vec<&str> = audit.iter().map(|(a, _, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.vacation_on",
            "mail.vacation_off",
            "mail.vacation_on",
            "mail.vacation_changed"
        ]
    );
    let (_, actor, details) = &audit[0];
    assert_eq!(actor, ADA);
    assert_eq!(details["account"].to_string(), id);
    assert_eq!(details["method"], "mailbox_login");
    assert_eq!(details["startDate"], "2026-12-21");
    assert_eq!(details["endDate"], "2027-01-03");
    assert_eq!(details["timeZone"], "Europe/Berlin");
    assert_eq!(audit[3].2["changed"], json!(["days"]));
    for (_, _, details) in &audit {
        let text = details.to_string();
        assert!(!text.contains("Away until"), "no subject in {text}");
        assert!(!text.contains("read mail"), "no message in {text}");
    }

    // The old version is out of date: nothing written.
    let before = fakes.sieve.scripts();
    let out = c.put(&path(&id), &body(&v1, reply(true))).await.json();
    assert_eq!(out["outcome"], "changed_elsewhere", "{out}");
    assert_eq!(fakes.sieve.scripts(), before);
    assert!(!fakes
        .sieve
        .commands()
        .iter()
        .any(|c| c.starts_with("DELETESCRIPT")));
}

#[tokio::test]
async fn the_filter_rules_and_the_reply_keep_each_other() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let rule = json!({
        "id": "r1", "name": "Receipts", "enabled": true, "match": "all",
        "conditions": [{ "field": "subject", "op": "contains", "value": "receipt" }],
        "actions": [{ "action": "move_to", "folder": "Receipts" }],
        "stop": false
    });
    let filters = format!("/api/v1/mail/accounts/{id}/filters");
    let out = c
        .put(&filters, &json!({ "version": "none", "rules": [rule] }))
        .await
        .json();
    let version = out["filters"]["version"].as_str().unwrap().to_owned();
    let out = c.put(&path(&id), &body(&version, reply(true))).await.json();
    assert_eq!(out["outcome"], "saved", "{out}");
    let version = out["vacation"]["version"].as_str().unwrap().to_owned();
    // The filters read the same script: the rule is still there.
    let view = c.get(&filters).await.json();
    assert_eq!(view["version"], version);
    assert_eq!(view["rules"][0]["name"], "Receipts");
    // A filters save keeps the reply.
    let out = c
        .put(&filters, &json!({ "version": version, "rules": [] }))
        .await
        .json();
    assert_eq!(out["outcome"], "saved", "{out}");
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["vacation"]["subject"], "Away until 4 January");
    let script = String::from_utf8_lossy(&f.sieve.scripts()["wemailit"]).into_owned();
    assert!(script.contains("vacation :days 7"));
}

#[tokio::test]
async fn fields_are_checked_on_the_server_before_connecting() {
    let (fakes, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let put = |v: Value| body("none", v);

    let mut bad = reply(true);
    bad["subject"] = json!("x".repeat(151));
    bad["message"] = json!("secret-text ".repeat(400));
    bad["days"] = json!(31);
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        fields(&r.json()),
        [
            ("vacation.subject".into(), "too_long".into()),
            ("vacation.message".into(), "too_long".into()),
            ("vacation.days".into(), "bad_days".into()),
        ]
    );
    assert!(!r.body.contains("secret-text"), "nothing typed is echoed");

    // Injection attempts: control characters are refused.
    let mut bad = reply(true);
    bad["subject"] = json!("Away\";\r\ndiscard;");
    bad["message"] = json!("Hi\r.\r\nkeep;\u{0}");
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(
        fields(&r.json()),
        [
            ("vacation.subject".into(), "control_character".into()),
            ("vacation.message".into(), "control_character".into()),
        ]
    );

    // Empty while on; one day only; the last before the first; an unknown
    // zone; an address that is not the account's.
    let mut bad = reply(true);
    bad["subject"] = json!(" ");
    bad["message"] = json!("");
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(
        fields(&r.json()),
        [
            ("vacation.subject".into(), "empty_subject".into()),
            ("vacation.message".into(), "empty_message".into()),
        ]
    );
    let mut bad = reply(true);
    bad["endDate"] = Value::Null;
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(
        fields(&r.json()),
        [("vacation.endDate".into(), "no_day".into())]
    );
    let mut bad = reply(true);
    bad["endDate"] = json!("2026-12-01");
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(
        fields(&r.json()),
        [("vacation.endDate".into(), "last_before_first".into())]
    );
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "timeZone": "Mars/Olympus", "vacation": reply(true) }),
        )
        .await;
    assert_eq!(
        fields(&r.json()),
        [("timeZone".into(), "unknown_zone".into())]
    );
    let mut bad = reply(true);
    bad["addresses"] = json!(["boss@example.org"]);
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(
        fields(&r.json()),
        [("vacation.addresses".into(), "unknown_address".into())]
    );

    // Off: an empty text is kept as it is.
    let mut off = reply(false);
    off["subject"] = json!("");
    off["message"] = json!("");
    let r = c.put(&path(&id), &put(off)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let commands = fakes.sieve.commands().len();

    // Not a whole number of days, unknown fields, a version WeMailIt never
    // gave, a body over the cap.
    let mut bad = reply(true);
    bad["days"] = json!(2.5);
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let mut bad = reply(true);
    bad["extra"] = json!(1);
    let r = c.put(&path(&id), &put(bad)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = c
        .put(&path(&id), &body(&"x".repeat(500), reply(true)))
        .await;
    assert_eq!(fields(&r.json()), [("version".into(), "invalid".into())]);
    let mut big = reply(true);
    big["message"] = json!("x".repeat(70_000));
    let r = c.put(&path(&id), &put(big)).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(
        fakes.sieve.commands().len(),
        commands,
        "nothing was connected to"
    );
}

#[tokio::test]
async fn other_peoples_accounts_csrf_and_the_shared_rate_limit() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_filters.max = 2;
    policies.mail_vacation_read.max = 2;
    let (f, s) = start(None, Some(&policies)).await;
    let (mut a, _) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (_b, b_id) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let commands = f.sieve.commands().len();
    let foreign = a.get(&path(&b_id)).await;
    let absent = a.get(&path("987654321")).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, absent.body);
    let r = a.put(&path(&b_id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        f.sieve.commands().len(),
        commands,
        "nothing was connected to"
    );

    // Without the CSRF token.
    let saved = a.csrf.take();
    let r = a
        .send(
            Method::PUT,
            &path(&b_id),
            Some(&body("none", reply(true))),
            &[],
        )
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    a.csrf = saved;

    // Two reads counted in the reads' own window, one save in the window the
    // save shares with the filters (the one without the CSRF token is
    // refused before it is counted).
    let r = a.get(&path(&b_id)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    // Reads used up do not stop a save...
    let r = a.put(&path(&b_id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // ...which is counted with the filters.
    let r = a
        .get(&format!("/api/v1/mail/accounts/{b_id}/filters"))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    let r = a.put(&path(&b_id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

#[tokio::test]
async fn many_reads_do_not_use_up_the_saves() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_vacation_read.max = 2;
    let (_f, s) = start(None, Some(&policies)).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    for _ in 0..2 {
        assert_eq!(c.get(&path(&id)).await.status, StatusCode::OK);
    }
    let r = c.get(&path(&id)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    let r = c.put(&path(&id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved");
}

#[tokio::test]
async fn without_a_zone_the_stored_one_is_kept_and_shown_as_known() {
    let (_f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    // Days without a zone, and none stored.
    let r = c
        .put(
            &path(&id),
            &json!({ "version": "none", "timeZone": null, "vacation": reply(true) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        fields(&r.json()),
        [("timeZone".into(), "unknown_zone".into())]
    );
    let out = c
        .put(
            &path(&id),
            &json!({ "version": "none", "timeZone": "Asia/Kolkata", "vacation": reply(true) }),
        )
        .await
        .json();
    assert_eq!(out["outcome"], "saved", "{out}");
    let version = out["vacation"]["version"].as_str().unwrap().to_owned();
    let mut later = reply(true);
    later["startDate"] = json!("2026-12-22");
    let out = c
        .put(
            &path(&id),
            &json!({ "version": version, "timeZone": null, "vacation": later }),
        )
        .await
        .json();
    assert_eq!(out["outcome"], "saved", "{out}");
    assert_eq!(out["vacation"]["vacation"]["timeZone"], "Asia/Kolkata");
    assert_eq!(out["vacation"]["vacation"]["startDate"], "2026-12-22");
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["vacation"]["timeZone"], "Asia/Kolkata");
    assert_eq!(view["vacation"]["timeZoneKnown"], true);
}

#[tokio::test]
async fn a_reply_that_makes_the_script_too_large_is_a_field_problem() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_filters.max = 1000;
    let (f, s) = start(None, Some(&policies)).await;
    // A mail server that takes larger scripts than WeMailIt writes.
    f.sieve.set_quota(4 * 1024 * 1024);
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    // Rules of about 2 KB each in the script, as many as fit with room for
    // less than the reply.
    let rule = |i: usize| {
        json!({
            "id": format!("r{i}"), "name": format!("Rule {i}"), "enabled": true, "match": "all",
            "conditions": [{ "field": "subject", "op": "contains",
                             "value": format!("{i:04}{}", "x".repeat(996)) }],
            "actions": [{ "action": "move_to", "folder": "Receipts" }],
            "stop": false
        })
    };
    let filters = format!("/api/v1/mail/accounts/{id}/filters");
    let mut rules: Vec<Value> = Vec::new();
    let mut version = "none".to_owned();
    // Grow in steps until a save is refused as too large, then keep the
    // last one that fit.
    let mut step = 64;
    loop {
        let mut more = rules.clone();
        more.extend((rules.len()..rules.len() + step).map(rule));
        let r = c
            .put(&filters, &json!({ "version": version, "rules": more }))
            .await;
        if r.status == StatusCode::OK {
            rules = more;
            version = r.json()["filters"]["version"].as_str().unwrap().to_owned();
            continue;
        }
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        if step == 1 {
            break;
        }
        step /= 2;
    }
    let before = f.sieve.scripts();
    let mut long = reply(true);
    long["message"] = json!("ü".repeat(4000));
    let r = c.put(&path(&id), &body(&version, long)).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        fields(&r.json()),
        [("vacation".into(), "script_too_large".into())]
    );
    assert_eq!(f.sieve.scripts(), before, "nothing written");
}

#[tokio::test]
async fn a_reply_made_elsewhere_is_shown_read_only() {
    let (f, s) = start(None, None).await;
    f.sieve.put(
        "sogo",
        b"require [\"vacation\"];\r\nvacation :days 5 :subject \"Out of office\" text:\r\nBack on Monday.\r\n.\r\n;\r\n",
        true,
    );
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["editable"], false, "{view}");
    assert_eq!(view["madeElsewhere"]["scriptName"], "sogo");
    assert_eq!(view["found"]["readable"], true);
    assert_eq!(view["found"]["subject"], "Out of office");
    assert_eq!(view["found"]["days"], 5);
    assert_eq!(view["found"]["message"], "Back on Monday.");
    let version = view["version"].as_str().unwrap().to_owned();
    let before = f.sieve.scripts();
    let out = c.put(&path(&id), &body(&version, reply(true))).await.json();
    assert_eq!(out["outcome"], "read_only", "{out}");
    assert_eq!(f.sieve.scripts(), before);
    assert_eq!(f.sieve.active().as_deref(), Some("sogo"));
    assert_eq!(entries(&s).await.len(), 0);
}

#[tokio::test]
async fn servers_without_dates_or_vacation() {
    let (f, s) = start(Some("fileinto vacation imap4flags"), None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["supported"], true);
    assert_eq!(view["dates"], false);
    let out = c.put(&path(&id), &body("none", reply(true))).await.json();
    assert_eq!(out["outcome"], "missing_extensions", "{out}");
    assert_eq!(out["missingExtensions"], json!(["date", "relational"]));
    assert!(f.sieve.scripts().is_empty());
    // Without dates it runs from saving until turned off.
    let mut undated = reply(true);
    undated["startDate"] = Value::Null;
    undated["endDate"] = Value::Null;
    let out = c.put(&path(&id), &body("none", undated)).await.json();
    assert_eq!(out["outcome"], "saved", "{out}");
    assert!(out["vacation"]["vacation"]["startDate"].is_null());

    let (f, s) = start(Some("fileinto imap4flags"), None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let view = c.get(&path(&id)).await.json();
    assert_eq!(view["supported"], false);
    let out = c.put(&path(&id), &body("none", reply(true))).await.json();
    assert_eq!(out["outcome"], "missing_extensions", "{out}");
    assert!(f.sieve.scripts().is_empty());
}

#[tokio::test]
async fn no_filter_service_and_a_refused_sign_in_are_states() {
    let (_fake, s) = mailfake::start().await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let r = c.get(&path(&id)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "unavailable");
    let out = c.put(&path(&id), &body("none", reply(true))).await.json();
    assert_eq!(out["outcome"], "unavailable", "{out}");

    let (_f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = c.get(&path(&id)).await;
    assert_eq!(r.json()["status"], "sign_in_refused", "{}", r.body);
    assert!(!r.body.contains(BEA_PASSWORD));
}

/// Waits up to 10 s for an audit entry `action`.
async fn wait_for_entry(s: &TestServer, action: &str) -> Value {
    for _ in 0..200 {
        if let Some((_, _, d)) = entries(s).await.into_iter().find(|(a, _, _)| a == action) {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no {action} entry: {:?}", entries(s).await);
}

#[tokio::test]
async fn a_save_is_recorded_when_the_client_goes_away() {
    let (f, s) = start(None, None).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    f.sieve
        .stall(Some(("PUTSCRIPT", Duration::from_millis(1500))));
    // The client gives up (the handler's future is dropped) while the
    // script is on its way.
    let gone = tokio::time::timeout(
        Duration::from_millis(300),
        c.put(&path(&id), &body("none", reply(true))),
    )
    .await;
    assert!(gone.is_err(), "the save answered before the stall ended");
    let details = wait_for_entry(&s, "mail.vacation_on").await;
    assert_eq!(details["startDate"], "2026-12-21");
    f.sieve.stall(None);
    assert!(f.sieve.scripts().contains_key("wemailit"));
}

#[tokio::test]
async fn a_save_that_times_out_is_recorded_as_unknown() {
    let (f, s) = start_with(None, None, Some(Duration::from_secs(1))).await;
    let (mut c, id) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    f.sieve.stall(Some(("PUTSCRIPT", Duration::from_secs(3))));
    let r = c.put(&path(&id), &body("none", reply(true))).await;
    assert_eq!(r.status, StatusCode::GATEWAY_TIMEOUT, "{}", r.body);
    let details = wait_for_entry(&s, "mail.vacation_unknown").await;
    assert_eq!(details["outcome"], "unknown");
    assert_eq!(details["enabled"], true);
    assert_eq!(details["startDate"], "2026-12-21");
    assert_eq!(details["timeZone"], "Europe/Berlin");
    assert_eq!(details["account"].to_string(), id);
    let text = details.to_string();
    assert!(!text.contains("Away until"), "no subject in {text}");
    assert!(!text.contains(ADA), "no address in {text}");
    f.sieve.stall(None);
}
