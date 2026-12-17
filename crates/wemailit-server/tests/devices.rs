//! Linked desktop apps: the link request and its code, approval in the
//! browser, the device token, check-in, Lock, Unlink, Block and signing in
//! again, against real PostgreSQL. Covers who may call each route, replaying
//! and racing a link request, expiry, the audit rows, and that tokens are
//! stored only as hashes.
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::{Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};

const SAM: &str = "sam@example.com";
const INES: &str = "ines@example.com";

fn id_of(email: &str) -> String {
    format!("u-{}", email.replace(['@', '.'], "-"))
}

async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

fn app_info() -> Value {
    json!({ "deviceName": "SAM-LAPTOP", "platform": "Windows 11", "appVersion": "0.9.0" })
}

fn check_in_body() -> Value {
    json!({ "deviceName": "SAM-LAPTOP", "platform": "Windows 11", "appVersion": "0.9.1",
            "mailAccounts": 2 })
}

/// Link This App's body: the code the app shows, typed by the person.
fn code_body(request: &Value) -> Value {
    json!({ "code": request["code"] })
}

/// A code that is not `code` (same shape).
fn other_code(code: &str) -> String {
    let first = if code.starts_with('A') { 'C' } else { 'A' };
    format!("{first}{}", &code[1..])
}

/// The desktop app: no cookies, a device token when it has one.
async fn app_send(
    s: &TestServer,
    method: Method,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
) -> Res {
    let mut c = s.client();
    c.ip = "198.51.100.7:50000".parse().unwrap();
    let auth = token.map(|t| format!("Bearer {t}"));
    let extra: Vec<(&str, &str)> = auth
        .as_deref()
        .map_or_else(Vec::new, |a| vec![("authorization", a)]);
    c.send(method, path, body, &extra).await
}

async fn check_in(s: &TestServer, token: &str) -> Res {
    app_send(
        s,
        Method::POST,
        "/api/v1/device/check-in",
        Some(&check_in_body()),
        Some(token),
    )
    .await
}

async fn poll(s: &TestServer, request: &Value) -> Res {
    app_send(
        s,
        Method::POST,
        &format!(
            "/api/v1/device-links/{}/poll",
            request["requestId"].as_str().unwrap()
        ),
        Some(&json!({ "pollToken": request["pollToken"] })),
        None,
    )
    .await
}

async fn new_request(s: &TestServer) -> Value {
    let r = app_send(
        s,
        Method::POST,
        "/api/v1/device-links",
        Some(&app_info()),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    r.json()
}

/// Links an app for `who` (signed in) and returns (device token, device id).
async fn link(s: &TestServer, who: &mut Client<'_>) -> (String, String) {
    let req = new_request(s).await;
    let id = req["requestId"].as_str().unwrap();
    let r = who
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = poll(s, &req).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["status"], "linked", "{v}");
    (
        v["deviceToken"].as_str().unwrap().to_owned(),
        v["deviceId"].as_str().unwrap().to_owned(),
    )
}

fn actions(s: &TestServer) -> Vec<String> {
    s.dir.sql(|c| {
        c.query_map("SELECT action FROM audit_log ORDER BY id", [], |r| r.get(0))
            .unwrap()
    })
}

#[tokio::test]
async fn a_desktop_app_links_after_the_person_approves_the_same_code() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;

    let req = new_request(&s).await;
    let code = req["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 7);
    assert_eq!(&code[3..4], "-");
    assert_eq!(req["expiresAt"], 1_800_000_000 + 600);
    // Relative too, for an app whose clock differs from the server's.
    assert_eq!(req["expiresInSeconds"], 600);
    let id = req["requestId"].as_str().unwrap().to_owned();
    assert_eq!(
        req["linkPath"],
        format!("/link-device?request={id}").as_str()
    );

    // Waiting until someone answers in the browser.
    assert_eq!(poll(&s, &req).await.json()["status"], "waiting");

    // The browser is never told the code: the person types it.
    let r = sam.get(&format!("/api/v1/device-links/{id}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert!(v.get("code").is_none(), "{v}");
    assert_eq!(v["deviceName"], "SAM-LAPTOP");
    assert_eq!(v["state"], "waiting");
    assert!(v.get("pollToken").is_none());

    // Case, spaces and a missing dash do not matter.
    let typed = format!(" {}{} ", code[..3].to_lowercase(), &code[4..]);
    let r = sam
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &json!({ "code": typed }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["state"], "approved");
    assert!(r.json().get("code").is_none());
    // Approving twice is refused.
    let r = sam
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let r = poll(&s, &req).await;
    let v = r.json();
    assert_eq!(v["status"], "linked", "{v}");
    assert_eq!(v["person"]["email"], SAM);
    let token = v["deviceToken"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 43);

    // The token is handed out once: a replay is told expired, with no token.
    let r = poll(&s, &req).await;
    assert_eq!(r.json()["status"], "expired");
    assert!(r.json().get("deviceToken").is_none());
    assert_eq!(
        sam.get(&format!("/api/v1/device-links/{id}")).await.json()["state"],
        "linked"
    );

    // Check-in: active, and the device shows for the person and administrators.
    let r = check_in(&s, &token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["status"], "active");
    assert_eq!(v["checkInSeconds"], 300);
    assert_eq!(v["offlineLimitSeconds"], 7 * 24 * 3600);
    assert!(v.get("administratorContact").is_none());
    let own = sam.get("/api/v1/account/devices").await.json();
    assert_eq!(own["devices"][0]["name"], "SAM-LAPTOP");
    assert_eq!(own["devices"][0]["appVersion"], "0.9.1");
    assert_eq!(own["devices"][0]["status"], "active");
    assert!(own["devices"][0].get("mailAccounts").is_none());
    let mut a = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["mailAccounts"], 2);
    assert_eq!(list["devices"][0]["person"]["email"], SAM);
    let people = a.get("/api/v1/admin/people").await.json();
    let sam_row = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == SAM)
        .unwrap()
        .clone();
    assert_eq!(sam_row["devices"], 1);

    let acts = actions(&s);
    assert!(acts.contains(&"device.link_approved".to_owned()));
    assert!(acts.contains(&"device.linked".to_owned()));

    // Tokens and codes are stored only as hashes (the code not at all).
    let stored = s.dir.db_bytes();
    for secret in [
        token.as_str(),
        req["pollToken"].as_str().unwrap(),
        code.as_str(),
    ] {
        assert!(
            !stored.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "a token is stored in the clear"
        );
    }
    // And never shown to the administrator.
    let seen = a.log.join("\n");
    assert!(!seen.contains(&token));
    // The code is in no answer to the browser and in no audit row.
    let browser = sam.log.join("\n");
    assert!(!browser.contains(code.as_str()));
    assert!(!browser.contains(&code.replace('-', "")));
    let audit: String = s.dir.sql(|c| {
        c.query_map("SELECT details FROM audit_log", [], |r| r.get::<String>(0))
            .unwrap()
            .join("\n")
    });
    assert!(!audit.contains(code.as_str()));
    assert!(!audit.contains(&code.replace('-', "")));
}

/// Someone sends a person the real link page: without the code on the
/// person's own screen, approving cannot link. Wrong codes are counted; the
/// fifth cancels the request and the app is told so.
#[tokio::test]
async fn wrong_codes_are_refused_counted_and_cancel_the_request() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    let code = req["code"].as_str().unwrap();
    let path = format!("/api/v1/device-links/{id}/approve");

    // A phished click-through: no code, or an empty one, links nothing.
    let r = sam.post(&path, &json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = sam.post(&path, &json!({ "code": " " })).await;
    assert_eq!(r.field_errors(), ["code"]);
    let r = sam.post(&path, &json!({ "code": "AB" })).await;
    assert_eq!(r.field_errors(), ["code"]);
    assert_eq!(poll(&s, &req).await.json()["status"], "waiting");

    let wrong = other_code(code);
    for n in 1..=4 {
        let r = sam.post(&path, &json!({ "code": wrong })).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{n}: {}",
            r.body
        );
        assert_eq!(r.json()["fields"][0]["code"], "wrong_code", "{}", r.body);
        assert!(r
            .body
            .contains("That code does not match the one in your app."));
        assert!(!r.body.contains(code));
        assert_eq!(poll(&s, &req).await.json()["status"], "waiting");
    }
    let counted: i64 = s.dir.sql(|c| {
        c.query_row("SELECT wrong_codes FROM device_link_requests", [], |r| {
            r.get(0)
        })
        .unwrap()
    });
    assert_eq!(counted, 4);
    // The fifth cancels it: even the right code no longer links.
    let r = sam.post(&path, &json!({ "code": wrong })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
    let r = sam.post(&path, &code_body(&req)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
    let acts = actions(&s);
    assert!(acts.contains(&"device.link_cancelled_wrong_codes".to_owned()));
    // Every wrong code is recorded (with the count, never the code).
    assert_eq!(
        acts.iter()
            .filter(|a| *a == "device.link_wrong_code")
            .count(),
        4
    );
    let devices: i64 = s.dir.sql(|c| {
        c.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(devices, 0);
    assert!(!sam.log.join("\n").contains(code));
}

/// Wrong codes are also limited per person, across requests.
#[tokio::test]
async fn wrong_codes_are_limited_per_person() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let mut last = StatusCode::OK;
    // Three requests, four wrong codes each (none is cancelled): the eleventh
    // wrong code is refused before it is checked.
    for _ in 0..3 {
        let req = new_request(&s).await;
        let id = req["requestId"].as_str().unwrap();
        let wrong = other_code(req["code"].as_str().unwrap());
        for _ in 0..4 {
            last = sam
                .post(
                    &format!("/api/v1/device-links/{id}/approve"),
                    &json!({ "code": wrong }),
                )
                .await
                .status;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn cancel_wrong_tokens_and_expiry() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;

    // Cancel.
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    let r = sam
        .post(&format!("/api/v1/device-links/{id}/deny"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
    let r = sam
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // A wrong poll token reads like an unknown request.
    let req = new_request(&s).await;
    let mut wrong = req.clone();
    wrong["pollToken"] = json!("A".repeat(43));
    assert_eq!(poll(&s, &wrong).await.status, StatusCode::NOT_FOUND);
    let mut unknown = req.clone();
    unknown["requestId"] = json!("nope");
    assert_eq!(poll(&s, &unknown).await.status, StatusCode::NOT_FOUND);

    // Ten minutes later the code no longer works, approved or not.
    s.clock.advance(601);
    assert_eq!(poll(&s, &req).await.json()["status"], "expired");
    let id = req["requestId"].as_str().unwrap();
    let r = sam
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(
        sam.get(&format!("/api/v1/device-links/{id}")).await.json()["state"],
        "expired"
    );

    // Approved, but collected too late.
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    sam.post(
        &format!("/api/v1/device-links/{id}/approve"),
        &code_body(&req),
    )
    .await;
    s.clock.advance(601);
    // The browser page agrees with the app: expired, not "approved".
    assert_eq!(
        sam.get(&format!("/api/v1/device-links/{id}")).await.json()["state"],
        "expired"
    );
    assert_eq!(poll(&s, &req).await.json()["status"], "expired");
    let devices: i64 = s.dir.sql(|c| {
        c.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(devices, 0);

    // Bad app details.
    let r = app_send(
        &s,
        Method::POST,
        "/api/v1/device-links",
        Some(&json!({ "deviceName": "", "platform": "x".repeat(65), "appVersion": "1\n2" })),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.field_errors(), ["deviceName", "platform", "appVersion"]);
}

/// Two polls race for the same approved request: exactly one gets a token.
#[tokio::test]
async fn racing_polls_hand_out_one_device_token() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    for _ in 0..3 {
        let req = new_request(&s).await;
        let id = req["requestId"].as_str().unwrap();
        sam.post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
        let (a, b, c) = tokio::join!(poll(&s, &req), poll(&s, &req), poll(&s, &req));
        let tokens = [a, b, c]
            .iter()
            .filter(|r| r.json().get("deviceToken").is_some())
            .count();
        assert_eq!(tokens, 1);
    }
    let devices: i64 = s.dir.sql(|c| {
        c.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(devices, 3);
}

/// Two browsers answer the same request at once, one with Link This App (and
/// the right code), one with Cancel: exactly one wins, the other is told the
/// request is no longer waiting, and the app's poll matches the winner.
#[tokio::test]
async fn racing_approve_and_cancel_decide_once() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut tab1 = signed_in(&s, SAM, USER_PASSWORD).await;
    let mut tab2 = signed_in(&s, SAM, USER_PASSWORD).await;
    let (mut approved, mut denied) = (0, 0);
    for _ in 0..6 {
        let req = new_request(&s).await;
        let id = req["requestId"].as_str().unwrap();
        let approve = format!("/api/v1/device-links/{id}/approve");
        let deny = format!("/api/v1/device-links/{id}/deny");
        let (code, empty) = (code_body(&req), json!({}));
        let (r1, r2) = tokio::join!(tab1.post(&approve, &code), tab2.post(&deny, &empty));
        let mut statuses = [r1.status, r2.status];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::OK, StatusCode::CONFLICT],
            "{} / {}",
            r1.body,
            r2.body
        );
        let polled = poll(&s, &req).await.json()["status"].clone();
        if r1.status == StatusCode::OK {
            assert_eq!(r1.json()["state"], "approved");
            assert_eq!(polled, "linked");
            approved += 1;
        } else {
            assert_eq!(r2.json()["state"], "denied");
            assert_eq!(polled, "denied");
            denied += 1;
        }
    }
    assert_eq!(approved + denied, 6);
}

/// Two tabs approve the same request with the right code at once: one wins,
/// and one device is linked.
#[tokio::test]
async fn racing_approvals_with_the_code_approve_once() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut tab1 = signed_in(&s, SAM, USER_PASSWORD).await;
    let mut tab2 = signed_in(&s, SAM, USER_PASSWORD).await;
    for _ in 0..3 {
        let req = new_request(&s).await;
        let path = format!(
            "/api/v1/device-links/{}/approve",
            req["requestId"].as_str().unwrap()
        );
        let body = code_body(&req);
        let (r1, r2) = tokio::join!(tab1.post(&path, &body), tab2.post(&path, &body));
        let mut statuses = [r1.status, r2.status];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
        assert_eq!(poll(&s, &req).await.json()["status"], "linked");
    }
}

/// Block Person races a Link This App that already passed the session guard:
/// approval re-reads the person inside its transaction, so a request is never
/// left approved for a blocked person, and after Unblock nothing links.
#[tokio::test]
async fn approving_while_being_blocked_never_links_after_unblock() {
    for _ in 0..3 {
        let s = TestServer::new();
        let mut a = s.set_up().await;
        s.add_user(SAM, USER_PASSWORD).await;
        let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
        let req = new_request(&s).await;
        let approve = format!(
            "/api/v1/device-links/{}/approve",
            req["requestId"].as_str().unwrap()
        );
        let block = format!("/api/v1/admin/people/{}/block", id_of(SAM));
        let body = code_body(&req);
        let block_body = json!({ "blockSignIn": true, "blockMailcow": false });
        let (_, b) = tokio::join!(sam.post(&approve, &body), a.post(&block, &block_body));
        assert_eq!(b.status, StatusCode::OK, "{}", b.body);
        let state: String = s.dir.sql(|c| {
            c.query_row("SELECT state FROM device_link_requests", [], |r| r.get(0))
                .unwrap()
        });
        assert_ne!(state, "approved", "approved for a blocked person");
        let r = a
            .post(
                &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_ne!(poll(&s, &req).await.json()["status"], "linked");
    }
}

#[tokio::test]
async fn unknown_device_tokens_are_limited_per_address() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    let mut last = StatusCode::OK;
    for i in 0..21 {
        let token = format!("{i:A>43}");
        last = app_send(
            &s,
            Method::POST,
            "/api/v1/device/check-in",
            Some(&check_in_body()),
            Some(&token),
        )
        .await
        .status;
        if i < 20 {
            assert_eq!(last, StatusCode::UNAUTHORIZED, "{i}");
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

/// A locked, blocked or unlinking app cannot rename itself or change its
/// details at check-in; an unlinked app's token answers only "unlinked".
#[tokio::test]
async fn only_an_active_app_updates_its_details_and_unlinked_apps_learn_nothing() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;
    let renamed = json!({ "deviceName": "IT HELPDESK - PLEASE APPROVE", "platform": "Other",
                          "appVersion": "6.6.6", "mailAccounts": 99 });
    let name = |a: &Value| a["devices"][0]["name"].as_str().unwrap().to_owned();
    let send = |body: Value| {
        let token = token.clone();
        let s = &s;
        async move {
            app_send(
                s,
                Method::POST,
                "/api/v1/device/check-in",
                Some(&body),
                Some(&token),
            )
            .await
        }
    };

    a.post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(send(renamed.clone()).await.json()["status"], "locked");
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(name(&list), "SAM-LAPTOP");
    assert_eq!(list["devices"][0]["mailAccounts"], 0);
    a.post(
        &format!("/api/v1/admin/devices/{device}/unlock"),
        &json!({}),
    )
    .await;

    a.post(
        &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
        &json!({ "blockSignIn": true, "blockMailcow": false }),
    )
    .await;
    assert_eq!(
        send(renamed.clone()).await.json()["reason"],
        "person_blocked"
    );
    assert_eq!(
        name(&a.get("/api/v1/admin/devices").await.json()),
        "SAM-LAPTOP"
    );
    a.post(
        &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
        &json!({}),
    )
    .await;
    assert_eq!(
        send(renamed.clone()).await.json()["reason"],
        "sign_in_required"
    );
    assert_eq!(
        name(&a.get("/api/v1/admin/devices").await.json()),
        "SAM-LAPTOP"
    );

    a.post(
        &format!("/api/v1/admin/devices/{device}/unlink"),
        &json!({}),
    )
    .await;
    let v = send(renamed.clone()).await.json();
    assert_eq!(v["status"], "unlinked");
    assert!(v.get("person").is_none(), "{v}");
    let stored: String = s.dir.sql(|c| {
        c.query_row("SELECT name FROM devices", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(stored, "SAM-LAPTOP");
    // Asked again: still only "unlinked", nothing about the person.
    let r = send(renamed).await;
    let v = r.json();
    assert_eq!(v["status"], "unlinked");
    assert!(v.get("person").is_none(), "{v}");
    assert!(!r.body.contains(SAM));
}

#[tokio::test]
async fn lock_unlock_and_unlink_take_effect_at_the_next_check_in() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;

    let r = a
        .post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["devices"][0]["status"], "lock_pending");
    let r = a
        .post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let v = check_in(&s, &token).await.json();
    assert_eq!(v["status"], "locked");
    assert_eq!(v["reason"], "administrator");
    assert_eq!(v["administratorContact"], ADMIN_EMAIL);
    check_in(&s, &token).await;
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["status"], "locked");
    // Recorded once, at the first check-in after the lock.
    let acts = actions(&s);
    assert_eq!(
        acts.iter()
            .filter(|a| *a == "device.checked_in_after_lock")
            .count(),
        1
    );
    assert!(acts.contains(&"device.locked".to_owned()));

    let r = a
        .post(
            &format!("/api/v1/admin/devices/{device}/unlock"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(check_in(&s, &token).await.json()["status"], "active");

    let r = a
        .post(
            &format!("/api/v1/admin/devices/{device}/unlink"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["devices"][0]["status"], "unlink_pending");
    let v = check_in(&s, &token).await.json();
    assert_eq!(v["status"], "unlinked");
    // Gone from both lists; told "unlinked" again; never deleted.
    assert_eq!(
        a.get("/api/v1/admin/devices").await.json()["devices"],
        json!([])
    );
    assert_eq!(
        sam.get("/api/v1/account/devices").await.json()["devices"],
        json!([])
    );
    assert_eq!(check_in(&s, &token).await.json()["status"], "unlinked");
    let kept: i64 = s.dir.sql(|c| {
        c.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(kept, 1);
    assert!(actions(&s).contains(&"device.unlink_delivered".to_owned()));
    // An unlinked app cannot ask to sign in again.
    let r = app_send(
        &s,
        Method::POST,
        "/api/v1/device/sign-in-requests",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = a
        .post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_blocked_persons_apps_lock_and_open_after_signing_in_again() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;

    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["devicesLocked"], 1);
    let v = check_in(&s, &token).await.json();
    assert_eq!(
        (v["status"].as_str(), v["reason"].as_str()),
        (Some("locked"), Some("person_blocked"))
    );
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["status"], "person_blocked");
    // Unlock is refused while the person is blocked.
    let r = a
        .post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = a
        .post(
            &format!("/api/v1/admin/devices/{device}/unlock"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.json()["message"].as_str()),
        (StatusCode::CONFLICT, Some("Unblock the person first."))
    );

    // A blocked person cannot approve a sign-in request (no session).
    let r = app_send(
        &s,
        Method::POST,
        "/api/v1/device/sign-in-requests",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(
        r.json()["linkPath"]
            .as_str()
            .map(|p| p.starts_with("/link-device")),
        Some(true)
    );
    assert_eq!(r.json()["expiresInSeconds"], 600);

    // Unblock and unlock: still locked until Sam signs in again in the app.
    a.post(
        &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
        &json!({}),
    )
    .await;
    a.post(
        &format!("/api/v1/admin/devices/{device}/unlock"),
        &json!({}),
    )
    .await;
    let v = check_in(&s, &token).await.json();
    assert_eq!(v["reason"], "sign_in_required");
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["status"], "sign_in_required");

    let r = app_send(
        &s,
        Method::POST,
        "/api/v1/device/sign-in-requests",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let req = r.json();
    let id = req["requestId"].as_str().unwrap();
    // Another person cannot see or approve it: it reads like an unknown request.
    let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
    assert_eq!(
        ines.get(&format!("/api/v1/device-links/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ines.post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req)
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    // Sam approves: a new token; the old one stops working at once.
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let r = sam.get(&format!("/api/v1/device-links/{id}")).await;
    assert_eq!(r.json()["kind"], "sign_in");
    sam.post(
        &format!("/api/v1/device-links/{id}/approve"),
        &code_body(&req),
    )
    .await;
    let v = poll(&s, &req).await.json();
    assert_eq!(v["status"], "linked");
    assert_eq!(v["deviceId"], device.as_str());
    let new_token = v["deviceToken"].as_str().unwrap().to_owned();
    assert_ne!(new_token, token);
    assert_eq!(check_in(&s, &token).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(check_in(&s, &new_token).await.json()["status"], "active");
    assert!(actions(&s).contains(&"device.signed_in_again".to_owned()));
}

#[tokio::test]
async fn blocking_after_approval_stops_the_link() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    sam.post(
        &format!("/api/v1/device-links/{id}/approve"),
        &code_body(&req),
    )
    .await;
    a.post(
        &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
        &json!({ "blockSignIn": true, "blockMailcow": false }),
    )
    .await;
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
}

#[tokio::test]
async fn device_routes_need_a_valid_device_token() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    for (path, body) in [
        ("/api/v1/device/check-in", Some(check_in_body())),
        ("/api/v1/device/sign-in-requests", None),
    ] {
        for token in [None, Some("A".repeat(43)), Some("short".to_owned())] {
            let r = app_send(&s, Method::POST, path, body.as_ref(), token.as_deref()).await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::UNAUTHORIZED, "unauthenticated"),
                "{path}"
            );
        }
        // A session cookie is not a device token.
        let r = a.send(Method::POST, path, body.as_ref(), &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // A device token is not a session.
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, _) = link(&s, &mut sam).await;
    let r = app_send(
        &s,
        Method::GET,
        "/api/v1/account/devices",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = app_send(&s, Method::GET, "/api/v1/admin/devices", None, Some(&token)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// The check-in's details never stop the verdict: unknown fields, a long or
/// empty name, a count out of range or a body that is not JSON still learn
/// `locked` or `unlinked`; an active app's details are shortened, clamped or
/// kept, and the answer says which.
#[tokio::test]
async fn bad_check_in_details_never_hide_the_verdict() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;
    let send = |body: Option<Value>| {
        let token = token.clone();
        let s = &s;
        async move {
            app_send(
                s,
                Method::POST,
                "/api/v1/device/check-in",
                body.as_ref(),
                Some(&token),
            )
            .await
        }
    };
    let long_name = "M".repeat(80);
    let odd = json!({ "deviceName": long_name, "platform": "", "appVersion": 7,
                      "mailAccounts": 5000, "osBuild": "26200.1" });

    // Active: stored shortened and clamped; the empty and wrong-typed ones kept.
    let r = send(Some(odd.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["status"], "active");
    let notes: Vec<(String, String)> = v["adjustedDetails"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            (
                n["field"].as_str().unwrap().to_owned(),
                n["adjustment"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        notes,
        [
            ("deviceName".to_owned(), "shortened".to_owned()),
            ("platform".to_owned(), "ignored".to_owned()),
            ("appVersion".to_owned(), "ignored".to_owned()),
            ("mailAccounts".to_owned(), "clamped".to_owned()),
        ]
    );
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["name"], "M".repeat(64));
    assert_eq!(list["devices"][0]["platform"], "Windows 11");
    assert_eq!(list["devices"][0]["appVersion"], "0.9.0");
    assert_eq!(list["devices"][0]["mailAccounts"], 1000);
    // A clean check-in says nothing extra.
    assert!(check_in(&s, &token)
        .await
        .json()
        .get("adjustedDetails")
        .is_none());

    // Locked: still told so, whatever the body.
    a.post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    for body in [Some(odd.clone()), Some(json!("not an object")), None] {
        let whole_body_ignored = body.as_ref().is_none_or(|b| !b.is_object());
        // `None`: no body and no content type at all.
        let r = send(body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.json()["status"], "locked", "{}", r.body);
        if whole_body_ignored {
            assert_eq!(r.json()["adjustedDetails"][0]["field"], "body");
        }
    }

    // Unlinked: told so too.
    a.post(
        &format!("/api/v1/admin/devices/{device}/unlink"),
        &json!({}),
    )
    .await;
    assert_eq!(send(Some(odd)).await.json()["status"], "unlinked");
}

#[tokio::test]
async fn ordinary_people_cannot_administer_devices_and_see_only_their_own() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
    let (sam_token, sam_device) = link(&s, &mut sam).await;
    for path in ["lock", "unlock", "unlink"] {
        let r = ines
            .post(
                &format!("/api/v1/admin/devices/{sam_device}/{path}"),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        let r = sam
            .post(
                &format!("/api/v1/admin/devices/{sam_device}/{path}"),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        let r = s
            .client()
            .post(
                &format!("/api/v1/admin/devices/{sam_device}/{path}"),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(
        ines.get("/api/v1/admin/devices").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        ines.get("/api/v1/account/devices").await.json()["devices"],
        json!([])
    );
    assert_eq!(check_in(&s, &sam_token).await.json()["status"], "active");
    // Anonymous people cannot see or answer a link request.
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    assert_eq!(
        s.client()
            .get(&format!("/api/v1/device-links/{id}"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // An administrator has no extra power over someone else's link request
    // beyond any signed-in person: approving links it to the administrator.
    let r = a
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(poll(&s, &req).await.json()["person"]["email"], ADMIN_EMAIL);
}

#[tokio::test]
async fn link_requests_are_rate_limited_per_address() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    let mut last = StatusCode::OK;
    for _ in 0..11 {
        last = app_send(
            &s,
            Method::POST,
            "/api/v1/device-links",
            Some(&app_info()),
            None,
        )
        .await
        .status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

fn link_requests_stored(s: &TestServer) -> i64 {
    s.dir.sql(|c| {
        c.query_row("SELECT COUNT(*) FROM device_link_requests", [], |r| {
            r.get(0)
        })
        .unwrap()
    })
}

/// The every-minute housekeeping deletes link requests a day after they
/// expired (until then a late poll is told `expired`); the rest stay.
#[tokio::test]
async fn the_housekeeping_deletes_expired_link_requests() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    let old = new_request(&s).await;
    s.clock.advance(600 + 24 * 3600 - 1);
    let fresh = new_request(&s).await;
    s.state.housekeeping_pass().await;
    assert_eq!(link_requests_stored(&s), 2, "kept until a day after expiry");
    assert_eq!(poll(&s, &old).await.json()["status"], "expired");
    s.clock.advance(1);
    s.state.housekeeping_pass().await;
    assert_eq!(link_requests_stored(&s), 1);
    assert_eq!(poll(&s, &old).await.status, StatusCode::NOT_FOUND);
    assert_eq!(poll(&s, &fresh).await.json()["status"], "waiting");
}

/// Lock and Unlock are refused on a device that unlinks at its next check-in
/// (the unlink wins there), and nothing is recorded for them.
#[tokio::test]
async fn lock_and_unlock_are_refused_while_unlinking() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;
    a.post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    let r = a
        .post(
            &format!("/api/v1/admin/devices/{device}/unlink"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for change in ["unlock", "lock"] {
        let r = a
            .post(
                &format!("/api/v1/admin/devices/{device}/{change}"),
                &json!({}),
            )
            .await;
        assert_eq!(
            (r.status, r.json()["message"].as_str()),
            (
                StatusCode::CONFLICT,
                Some("This device unlinks at its next check-in.")
            ),
            "{change}"
        );
    }
    let acts = actions(&s);
    assert_eq!(acts.iter().filter(|x| *x == "device.locked").count(), 1);
    assert!(!acts.contains(&"device.unlocked".to_owned()));
    let list = a.get("/api/v1/admin/devices").await.json();
    assert_eq!(list["devices"][0]["status"], "unlink_pending");
    assert_eq!(check_in(&s, &token).await.json()["status"], "unlinked");
}

/// Sign In Again only for an app that needs it; a sign-in request whose
/// device is unlinked before the app collects it links nothing, and the
/// browser page and the app both say `denied`. Wrong codes count on a sign-in
/// request as on a link request.
#[tokio::test]
async fn signing_in_again_edges() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, device) = link(&s, &mut sam).await;
    let ask = |token: String| {
        let s = &s;
        async move {
            app_send(
                s,
                Method::POST,
                "/api/v1/device/sign-in-requests",
                None,
                Some(&token),
            )
            .await
        }
    };
    // An active app does not need it; nor does one an administrator locked.
    let r = ask(token.clone()).await;
    assert_eq!(
        (r.status, r.json()["message"].as_str()),
        (
            StatusCode::CONFLICT,
            Some("This app does not need to sign in again.")
        )
    );
    a.post(&format!("/api/v1/admin/devices/{device}/lock"), &json!({}))
        .await;
    assert_eq!(ask(token.clone()).await.status, StatusCode::CONFLICT);
    a.post(
        &format!("/api/v1/admin/devices/{device}/unlock"),
        &json!({}),
    )
    .await;

    // Blocked and allowed again: now it does.
    let block = format!("/api/v1/admin/people/{}/block", id_of(SAM));
    a.post(
        &block,
        &json!({ "blockSignIn": true, "blockMailcow": false }),
    )
    .await;
    a.post(
        &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
        &json!({}),
    )
    .await;
    let r = ask(token.clone()).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let req = r.json();
    let id = req["requestId"].as_str().unwrap().to_owned();
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let approve = format!("/api/v1/device-links/{id}/approve");
    let wrong = other_code(req["code"].as_str().unwrap());
    let r = sam.post(&approve, &json!({ "code": wrong })).await;
    assert_eq!(r.json()["fields"][0]["code"], "wrong_code", "{}", r.body);
    let wrong_codes: i64 = s.dir.sql(|c| {
        c.query_row(
            "SELECT wrong_codes FROM device_link_requests WHERE kind = 'sign_in'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(wrong_codes, 1);
    let r = sam.post(&approve, &code_body(&req)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Unlinked before the app collects: nothing is linked or renewed.
    a.post(
        &format!("/api/v1/admin/devices/{device}/unlink"),
        &json!({}),
    )
    .await;
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
    assert_eq!(
        sam.get(&format!("/api/v1/device-links/{id}")).await.json()["state"],
        "denied"
    );
    assert_eq!(poll(&s, &req).await.json()["status"], "denied");
    // The old token still only learns it is unlinked.
    assert_eq!(check_in(&s, &token).await.json()["status"], "unlinked");
    assert!(!actions(&s).contains(&"device.signed_in_again".to_owned()));
}

/// The lock screen of a blocked person's app names the administrator who
/// blocked them, while that administrator can still sign in.
#[tokio::test]
async fn a_blocked_persons_lock_screen_names_who_blocked_them() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET role = 'administrator' WHERE email = ?1",
            wemailit_sql::params![INES],
        )
        .unwrap();
    });
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, _) = link(&s, &mut sam).await;
    let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
    let r = ines
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = check_in(&s, &token).await.json();
    assert_eq!(v["reason"], "person_blocked");
    assert_eq!(v["administratorContact"], INES);
    // Once Ines cannot sign in either, another administrator is named.
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET disabled = TRUE WHERE email = ?1",
            wemailit_sql::params![INES],
        )
        .unwrap();
    });
    let v = check_in(&s, &token).await.json();
    assert_eq!(v["administratorContact"], ADMIN_EMAIL);
}

/// An app that has not checked in for a day shows as not seen.
#[tokio::test]
async fn an_app_not_seen_for_a_day_says_so() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let (token, _) = link(&s, &mut sam).await;
    s.clock.advance(24 * 3600 - 1);
    let mut a2 = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(
        a2.get("/api/v1/admin/devices").await.json()["devices"][0]["status"],
        "active"
    );
    s.clock.advance(1);
    let mut a3 = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(
        a3.get("/api/v1/admin/devices").await.json()["devices"][0]["status"],
        "not_seen"
    );
    check_in(&s, &token).await;
    assert_eq!(
        a3.get("/api/v1/admin/devices").await.json()["devices"][0]["status"],
        "active"
    );
}

#[tokio::test]
async fn the_recovery_sign_in_cannot_link_an_app() {
    let s = TestServer::new();
    let _ = s.set_up().await;
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    r_client.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let req = new_request(&s).await;
    let id = req["requestId"].as_str().unwrap();
    let r = r_client
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &code_body(&req),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}
