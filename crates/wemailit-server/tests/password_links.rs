//! Reset WeMailIt Password (design/mockups/admin-password-reset.html, D1 to
//! D21): an administrator makes a one-time link with which another person
//! chooses a new WeMailIt password. Every rule, each refusal, the person's page,
//! the one-time notice and the server command, through the router with the
//! manual clock.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::{totp, Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};

const USER_EMAIL: &str = "user@example.com";
const NEW_PASSWORD: &str = "Link-New-Pa55phrase-Harbor";

fn id_of(email: &str) -> String {
    format!("u-{}", email.replace(['@', '.'], "-"))
}

fn link_path(email: &str) -> String {
    format!("/api/v1/admin/people/{}/password-link", id_of(email))
}

fn keep_csrf(c: &mut Client<'_>, r: &Res) {
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
}

async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

/// Makes a link (after a fresh proof); returns the response.
async fn make(a: &mut Client<'_>, email: &str, body: &Value) -> Res {
    a.confirm_password(ADMIN_PASSWORD).await;
    a.post(&link_path(email), body).await
}

/// Makes a link and returns its token.
async fn make_token(a: &mut Client<'_>, email: &str, body: &Value) -> String {
    let r = make(a, email, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["linkToken"].as_str().unwrap().to_owned()
}

async fn check(p: &mut Client<'_>, token: &str) -> Res {
    p.post("/api/v1/set-password/check", &json!({ "token": token }))
        .await
}

async fn set(p: &mut Client<'_>, token: &str, password: &str) -> Res {
    p.post(
        "/api/v1/set-password/set",
        &json!({ "token": token, "password": password }),
    )
    .await
}

async fn audit(a: &mut Client<'_>) -> Vec<Value> {
    let r = a.get("/api/v1/admin/audit-log?limit=200").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["entries"].as_array().unwrap().clone()
}

fn entries<'a>(log: &'a [Value], action: &str) -> Vec<&'a Value> {
    log.iter().filter(|e| e["action"] == action).collect()
}

fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.dir.sql(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

fn sessions_of_user(s: &TestServer) -> i64 {
    count(
        s,
        "SELECT COUNT(*) FROM sessions x JOIN users u ON u.id = x.user_id \
         WHERE u.email = 'user@example.com'",
    )
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// A person who signs in with their mailbox or single sign-on only: no
/// WeMailIt password.
async fn add_person_without_password(s: &TestServer, email: &'static str) {
    s.state
        .db()
        .call(move |c| {
            wemailit_server::store::insert_user(
                c,
                &wemailit_server::store::NewUser {
                    public_id: &id_of(email),
                    email,
                    name: "Mailbox Person",
                    role: wemailit_server::store::Role::User,
                    two_step_setup_required: false,
                },
                1,
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

fn make_administrator(s: &TestServer, email: &'static str) {
    s.dir.sql(|c| {
        c.execute(
            &format!("UPDATE users SET role = 'administrator' WHERE email = '{email}'"),
            [],
        )
        .unwrap();
    });
}

/// Links a desktop app for the signed-in person `c`; returns its token.
async fn link_app(s: &TestServer, c: &mut Client<'_>, name: &str) -> String {
    let mut app = s.client();
    app.ip = "198.51.100.7:50000".parse().unwrap();
    let r = app
        .post(
            "/api/v1/device-links",
            &json!({ "deviceName": name, "platform": "Windows 11", "appVersion": "0.9.0" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let req = r.json();
    let id = req["requestId"].as_str().unwrap();
    let r = c
        .post(
            &format!("/api/v1/device-links/{id}/approve"),
            &json!({ "code": req["code"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = app
        .post(
            &format!("/api/v1/device-links/{id}/poll"),
            &json!({ "pollToken": req["pollToken"] }),
        )
        .await;
    r.json()["deviceToken"].as_str().unwrap().to_owned()
}

/// Opens a recovery session for the administrator (no two-step verification).
async fn recovery_client(s: &TestServer) -> Client<'_> {
    let mut r_client = s.client();
    r_client.ip = "203.0.113.77:41000".parse().unwrap();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery", "{}", r.body);
    keep_csrf(&mut r_client, &r);
    r_client
}

// ---------------------------------------------------------------------------
// The whole flow
// ---------------------------------------------------------------------------

/// D1 to D7, D16, D17, D20: made after a proof, shown once, only its hash kept;
/// the current password stops at once and every session and trusted browser
/// ends; the page sets the new password without signing in; linked desktop
/// apps and two-step verification stay; four audit entries kinds, none with
/// the token; a one-time notice at the next sign-in.
#[tokio::test]
async fn a_link_sets_a_new_password_once_and_does_not_sign_in() {
    let s = TestServer::builder()
        .public_origin("https://webmail.example.com")
        .build();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    let _app = link_app(&s, &mut u, "LAPTOP").await;
    // Two-step verification on for the person (unchanged by the link, D7).
    u.confirm_password(USER_PASSWORD).await;
    let r = u.post("/api/v1/account/two-step/setup", &json!({})).await;
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = u
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(sessions_of_user(&s) >= 1);

    // The state the panel and the dialog read.
    let st = a.get(&link_path(USER_EMAIL)).await;
    assert_eq!(st.status, StatusCode::OK, "{}", st.body);
    let st = st.json();
    assert_eq!(st["refused"], Value::Null);
    assert_eq!(st["openLink"], Value::Null);
    assert_eq!(st["twoStepOn"], true);
    assert_eq!(st["linkedDesktopApps"], 1);
    assert_eq!(st["linkedDesktopAppNames"], json!(["LAPTOP"]));
    assert_eq!(st["recovery"], false);

    // Without a fresh proof: nothing is made.
    s.clock.advance(6 * 60);
    let r = a.post(&link_path(USER_EMAIL), &json!({})).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 0);

    // Made, with the default Stop The Current Password Now.
    let r = make(
        &mut a,
        USER_EMAIL,
        &json!({ "reason": "  Forgot it, called me  " }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let made = r.json();
    let token = made["linkToken"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 43);
    assert_eq!(made["passwordStopped"], true);
    assert_eq!(made["expiresAt"], s.clock.now() + 24 * 3600);
    assert_eq!(made["linkBase"], "https://webmail.example.com");

    // The person was signed out; their old password no longer works.
    assert_eq!(sessions_of_user(&s), 0);
    assert_eq!(
        u.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    let mut old = s.client();
    old.ip = "198.51.100.20:1000".parse().unwrap();
    assert_eq!(
        old.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    // The desktop app stays linked (D6).
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM devices WHERE unlinked_at IS NULL AND unlink_requested_at IS NULL"
        ),
        1
    );

    // The state now shows the open link and the stopped password.
    let st = a.get(&link_path(USER_EMAIL)).await.json();
    assert_eq!(st["openLink"]["madeBy"], "Dana Reyes");
    assert_eq!(st["openLink"]["stoppedPassword"], true);
    assert_eq!(st["passwordStoppedAt"], s.clock.now());
    // Never shown again.
    assert!(!a.log.last().unwrap().contains(&token));

    // The person's page.
    let mut p = s.client();
    p.ip = "198.51.100.30:2000".parse().unwrap();
    let r = check(&mut p, &token).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["email"], USER_EMAIL);
    // A weak password: refused, the link still works.
    let r = set(&mut p, &token, "short").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), vec!["password"]);
    let r = set(&mut p, &token, USER_EMAIL).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(check(&mut p, &token).await.status, StatusCode::OK);
    // Set: 204, no cookie, no session (D3).
    let r = set(&mut p, &token, NEW_PASSWORD).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert!(r.set_cookies().is_empty(), "{:?}", r.set_cookies());
    assert_eq!(sessions_of_user(&s), 0);
    // Single use (D2).
    assert_eq!(check(&mut p, &token).await.status, StatusCode::NOT_FOUND);
    let r = set(&mut p, &token, "Another-Pa55phrase-Fern").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(
        r.json()["message"],
        "This link cannot be used. Ask your administrator for a new one."
    );

    // The new password signs in, and two-step verification is still asked.
    let mut n = s.client();
    n.ip = "198.51.100.40:3000".parse().unwrap();
    let r = n.login(USER_EMAIL, NEW_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut n, &r);
    s.clock.advance(30);
    let r = n
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut n, &r);

    // The one-time notice (D17).
    let r = n.get("/api/v1/account/password-link-notice").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let notice = r.json()["notice"].clone();
    assert_eq!(notice["madeBy"], "Dana Reyes");
    assert_eq!(notice["fromIp"], "198.51.100.30");
    assert_eq!(notice["passkeys"], 0);
    let r = n
        .send(
            Method::POST,
            "/api/v1/account/password-link-notice/dismiss",
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = n.get("/api/v1/account/password-link-notice").await;
    assert_eq!(r.json()["notice"], Value::Null);
    // Still linked, still two-step.
    let st = a.get(&link_path(USER_EMAIL)).await.json();
    assert_eq!(st["openLink"], Value::Null);
    assert_eq!(st["passwordStoppedAt"], Value::Null);
    assert_eq!(st["twoStepOn"], true);
    assert_eq!(st["linkedDesktopApps"], 1);

    // The audit log (D16): made and set, never the token.
    let log = audit(&mut a).await;
    let m = entries(&log, "account.password_link_made");
    assert_eq!(m.len(), 1);
    assert_eq!(m[0]["actor"], ADMIN_EMAIL);
    assert_eq!(m[0]["details"]["target"], USER_EMAIL);
    assert_eq!(m[0]["details"]["reason"], "Forgot it, called me");
    assert_eq!(m[0]["details"]["stopNow"], true);
    assert!(m[0]["details"]["sessionsEnded"].as_i64().unwrap() >= 1);
    assert_eq!(m[0]["details"]["fromRecoverySignIn"], false);
    let set_e = entries(&log, "account.password_set_by_link");
    assert_eq!(set_e.len(), 1);
    assert_eq!(set_e[0]["actor"], USER_EMAIL);
    assert_eq!(set_e[0]["details"]["linkMadeBy"], ADMIN_EMAIL);
    let all = serde_json::to_string(&log).unwrap();
    assert!(!all.contains(&token));
    assert!(!all.contains(NEW_PASSWORD));

    // Only the hash is stored (D20): neither the token nor the password is in
    // the database in the clear.
    let bytes = s.dir.db_bytes();
    assert!(!contains(&bytes, token.as_bytes()));
    assert!(!contains(&bytes, NEW_PASSWORD.as_bytes()));
    let hash = wemailit_server::crypto::hash_token(&token);
    let stored: Vec<u8> = s.dir.sql(|c| {
        c.query_row("SELECT token_hash FROM account_password_links", [], |r| {
            r.get(0)
        })
        .unwrap()
    });
    assert_eq!(stored, hash.to_vec());
    // Recent Activity in the person's panel shows both.
    let panel = a
        .get(&format!("/api/v1/admin/people/{}", id_of(USER_EMAIL)))
        .await;
    let activity = panel.json()["detail"]["activity"].clone();
    let actions: Vec<&str> = activity
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert!(
        actions.contains(&"account.password_link_made"),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"account.password_set_by_link"),
        "{actions:?}"
    );
}

/// D4 off: the current password keeps working and sessions stay until the new
/// one is set; then every session ends.
#[tokio::test]
async fn without_stop_now_the_password_works_until_the_new_one_is_set() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    let r = make(&mut a, USER_EMAIL, &json!({ "stopCurrentPassword": false })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["passwordStopped"], false);
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    assert_eq!(u.get("/api/v1/auth/session").await.status, StatusCode::OK);
    let mut other = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    let st = a.get(&link_path(USER_EMAIL)).await.json();
    assert_eq!(st["passwordStoppedAt"], Value::Null);
    assert_eq!(st["openLink"]["stoppedPassword"], false);

    let mut p = s.client();
    assert_eq!(
        set(&mut p, &token, NEW_PASSWORD).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(sessions_of_user(&s), 0);
    assert_eq!(
        other.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    let log = audit(&mut a).await;
    assert_eq!(
        entries(&log, "account.password_link_made")[0]["details"]["stopNow"],
        false
    );
    assert_eq!(
        entries(&log, "account.password_set_by_link")[0]["details"]["sessionsEnded"],
        2
    );
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// D9, D10, D19: not for yourself, not without a WeMailIt password, not for a
/// blocked person, a reason of at most 200 characters on one line, 404 for
/// nobody; another administrator is allowed.
#[tokio::test]
async fn each_refusal_makes_nothing() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    add_person_without_password(&s, "mailbox@example.com").await;
    s.add_user("other@example.com", USER_PASSWORD).await;
    make_administrator(&s, "other@example.com");
    let admin_id: String = s.dir.sql(|c| {
        c.query_row(
            "SELECT public_id FROM users WHERE email = 'dana@example.com'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });

    // Yourself.
    let own = format!("/api/v1/admin/people/{admin_id}/password-link");
    assert_eq!(a.get(&own).await.json()["refused"], "yourself");
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.post(&own, &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("Change your own password in Account Security"));

    // No WeMailIt password.
    assert_eq!(
        a.get(&link_path("mailbox@example.com")).await.json()["refused"],
        "no_password"
    );
    let r = make(&mut a, "mailbox@example.com", &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("has no WeMailIt password"));

    // A reason too long or on two lines.
    let r = make(&mut a, USER_EMAIL, &json!({ "reason": "x".repeat(201) })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), vec!["reason"]);
    let r = make(&mut a, USER_EMAIL, &json!({ "reason": "one\ntwo" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // An unknown field.
    let r = make(&mut a, USER_EMAIL, &json!({ "password": "x" })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Nobody.
    let r = a
        .post("/api/v1/admin/people/u-nobody/password-link", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(
        a.get("/api/v1/admin/people/u-nobody/password-link")
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // Blocked.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(USER_EMAIL)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        a.get(&link_path(USER_EMAIL)).await.json()["refused"],
        "blocked"
    );
    let r = make(&mut a, USER_EMAIL, &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().contains("is blocked"));

    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 0);
    assert_eq!(
        entries(&audit(&mut a).await, "account.password_link_made").len(),
        0
    );

    // Another administrator: allowed (D10).
    let r = make(&mut a, "other@example.com", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Only administrators: a person gets 403 on every route, and a device token
/// reaches none of them.
#[tokio::test]
async fn people_and_desktop_apps_cannot_use_the_routes() {
    let s = TestServer::new();
    let _a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    s.add_user("other@example.com", USER_PASSWORD).await;
    let mut u = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    u.confirm_password(USER_PASSWORD).await;
    let other = link_path("other@example.com");
    assert_eq!(u.get(&other).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        u.post(&other, &json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        u.post(&format!("{other}/withdraw"), &json!({}))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 0);

    // A linked desktop app's token: 401 on every non-public route here.
    let token = link_app(&s, &mut u, "DESK").await;
    let auth = format!("Bearer {token}");
    let (_, table) = wemailit_server::api::routes(&s.state);
    let mine: Vec<_> = table
        .iter()
        .filter(|r| {
            r.path.starts_with("/admin/people/{userId}/password-link")
                || r.path.starts_with("/account/password-link")
        })
        .filter(|r| r.access != wemailit_server::api::Access::Public)
        .collect();
    assert_eq!(mine.len(), 5, "the five signed-in routes");
    for r in mine {
        let path = common::concrete(r.path, &id_of("other@example.com"));
        let body = (r.method != Method::GET).then(|| json!({}));
        let mut d = s.client();
        let res = d
            .send(
                r.method.clone(),
                &path,
                body.as_ref(),
                &[("authorization", auth.as_str())],
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{} {path}", r.method);
    }
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 0);
}

// ---------------------------------------------------------------------------
// What stops a link
// ---------------------------------------------------------------------------

/// D2, D12, D13: a link stops after 24 hours, when withdrawn, when a newer one is
/// made, when the person is blocked and when they change their own password.
/// Every one of these gets the same 404 on the page.
#[tokio::test]
async fn expiry_withdraw_new_link_block_and_own_change_stop_a_link() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut p = s.client();
    p.ip = "198.51.100.50:5000".parse().unwrap();

    // Expiry.
    let t = make_token(&mut a, USER_EMAIL, &json!({ "stopCurrentPassword": false })).await;
    s.clock.advance(24 * 3600 - 1);
    assert_eq!(check(&mut p, &t).await.status, StatusCode::OK);
    s.clock.advance(1);
    assert_eq!(check(&mut p, &t).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        set(&mut p, &t, NEW_PASSWORD).await.status,
        StatusCode::NOT_FOUND
    );
    // The administrator's session ran out meanwhile: sign in again.
    let mut a = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(
        a.get(&link_path(USER_EMAIL)).await.json()["openLink"],
        Value::Null
    );

    // Withdraw Link (no proof needed); a second withdraw has nothing to stop.
    let t = make_token(&mut a, USER_EMAIL, &json!({ "stopCurrentPassword": false })).await;
    s.clock.advance(6 * 60);
    let w = format!("{}/withdraw", link_path(USER_EMAIL));
    let r = a.send(Method::POST, &w, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = a.send(Method::POST, &w, None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(check(&mut p, &t).await.status, StatusCode::NOT_FOUND);

    // A newer link stops the older one; only one is open.
    let t1 = make_token(&mut a, USER_EMAIL, &json!({ "stopCurrentPassword": false })).await;
    s.clock.advance(3600);
    let mut a = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let t2 = make_token(&mut a, USER_EMAIL, &json!({ "stopCurrentPassword": false })).await;
    assert_eq!(check(&mut p, &t1).await.status, StatusCode::NOT_FOUND);
    assert_eq!(check(&mut p, &t2).await.status, StatusCode::OK);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM account_password_links WHERE used_at IS NULL AND withdrawn_at IS NULL"
        ),
        1
    );

    // The person's own password change stops it (D12).
    let mut u = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    let r = u
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": USER_PASSWORD, "newPassword": NEW_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(check(&mut p, &t2).await.status, StatusCode::NOT_FOUND);

    // Block Person stops it (D9). The next day, the person limit is free again.
    s.clock.advance(24 * 3600);
    let mut a = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let t3 = make_token(&mut a, USER_EMAIL, &json!({})).await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(USER_EMAIL)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(check(&mut p, &t3).await.status, StatusCode::NOT_FOUND);
    // Unblocking does not bring it back.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/unblock", id_of(USER_EMAIL)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(check(&mut p, &t3).await.status, StatusCode::NOT_FOUND);

    // Each withdrawal is recorded with its reason.
    let log = audit(&mut a).await;
    let whys: Vec<&str> = entries(&log, "account.password_link_withdrawn")
        .iter()
        .map(|e| e["details"]["why"].as_str().unwrap())
        .collect();
    for why in ["withdrawn", "new_link", "password_changed", "blocked"] {
        assert!(whys.contains(&why), "{why} in {whys:?}");
    }
    let reasons: Vec<String> = s.dir.sql(|c| {
        let mut st = c
            .prepare("SELECT withdrawn_reason FROM account_password_links WHERE withdrawn_at IS NOT NULL ORDER BY created_at")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    });
    // The expired link is closed as well when the next one is made (only one
    // row per person is ever open), without an audit entry: it no longer worked.
    assert_eq!(
        reasons,
        vec![
            "new_link",
            "withdrawn",
            "new_link",
            "password_changed",
            "blocked"
        ]
    );
    // Refused page visits are recorded anonymously, never with the token.
    assert_ne!(entries(&log, "account.password_link_refused").len(), 0);
    let all = serde_json::to_string(&log).unwrap();
    for t in [&t, &t1, &t2, &t3] {
        assert!(!all.contains(t.as_str()));
    }
}

/// A malformed or unknown token gets the same 404 and counts as a failed
/// sign-in for the address: after the failure limit the page answers 429.
#[tokio::test]
async fn bad_links_are_limited_per_address() {
    let s = TestServer::new();
    let _a = s.set_up().await;
    let mut p = s.client();
    p.ip = "198.51.100.60:6000".parse().unwrap();
    let unknown = "A".repeat(43);
    let malformed = "!".repeat(43);
    for (i, t) in ["short", unknown.as_str(), malformed.as_str()]
        .iter()
        .enumerate()
    {
        let r = check(&mut p, t).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{i}: {}", r.body);
        assert_eq!(
            r.json()["message"],
            "This link cannot be used. Ask your administrator for a new one."
        );
    }
    let mut limited = false;
    for _ in 0..40 {
        let r = set(&mut p, &unknown, NEW_PASSWORD).await;
        if r.status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    }
    assert!(limited, "the failure limit per address applies");
    // Another address is not affected.
    let mut q = s.client();
    q.ip = "198.51.100.61:6000".parse().unwrap();
    assert_eq!(check(&mut q, &unknown).await.status, StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// Rate limits
// ---------------------------------------------------------------------------

/// D15: 3 links per person per day and 10 per administrator per hour, each
/// with `retryAfterSeconds`; nothing is made past a limit.
#[tokio::test]
async fn links_are_limited_per_person_and_per_administrator() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let people = [
        "p1@example.com",
        "p2@example.com",
        "p3@example.com",
        "p4@example.com",
    ];
    for p in people {
        s.add_user(p, USER_PASSWORD).await;
    }
    let body = json!({ "stopCurrentPassword": false });
    for _ in 0..3 {
        make_token(&mut a, people[0], &body).await;
    }
    let r = make(&mut a, people[0], &body).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("3 password links were made for Test User in the last day"));
    assert_eq!(r.json()["retryAfterSeconds"], 86_400);
    for p in &people[1..3] {
        for _ in 0..3 {
            make_token(&mut a, p, &body).await;
        }
    }
    make_token(&mut a, people[3], &body).await;
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 10);
    let r = make(&mut a, people[3], &body).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("You have made 10 password links in the last hour"));
    assert_eq!(r.json()["retryAfterSeconds"], 3600);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 10);
    // An hour later the administrator may make links again.
    s.clock.advance(3600);
    make_token(&mut a, people[3], &body).await;
}

// ---------------------------------------------------------------------------
// The recovery sign-in
// ---------------------------------------------------------------------------

/// An administrator can always recover another person (owner's decision): the
/// recovery sign-in reads the state without app names (point b), makes a link
/// after a fresh proof, marked `fromRecoverySignIn`, and withdraws one.
#[tokio::test]
async fn the_recovery_sign_in_can_make_and_withdraw_links() {
    let s = TestServer::new();
    let _a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = signed_in(&s, USER_EMAIL, USER_PASSWORD).await;
    let _app = link_app(&s, &mut u, "SECRET-NAME").await;

    let mut r_client = recovery_client(&s).await;
    let st = r_client.get(&link_path(USER_EMAIL)).await;
    assert_eq!(st.status, StatusCode::OK, "{}", st.body);
    let st = st.json();
    assert_eq!(st["recovery"], true);
    assert_eq!(st["linkedDesktopApps"], 1);
    assert_eq!(st["linkedDesktopAppNames"], Value::Null);
    assert!(!r_client.log.last().unwrap().contains("SECRET-NAME"));

    // Without a fresh proof: confirm_required.
    let r = r_client.post(&link_path(USER_EMAIL), &json!({})).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    let token = make_token(&mut r_client, USER_EMAIL, &json!({})).await;
    let mut p = s.client();
    assert_eq!(check(&mut p, &token).await.status, StatusCode::OK);
    // Security review M1: from the recovery sign-in Withdraw needs a fresh
    // proof too (a normal session does not, D13).
    s.clock.advance(6 * 60);
    let w = format!("{}/withdraw", link_path(USER_EMAIL));
    let r = r_client.send(Method::POST, &w, None, &[]).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(check(&mut p, &token).await.status, StatusCode::OK);
    r_client.confirm_password(ADMIN_PASSWORD).await;
    let r = r_client.send(Method::POST, &w, None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(check(&mut p, &token).await.status, StatusCode::NOT_FOUND);

    let log = audit(&mut r_client).await;
    let m = entries(&log, "account.password_link_made");
    assert_eq!(m[0]["details"]["fromRecoverySignIn"], true);
    let w = entries(&log, "account.password_link_withdrawn");
    assert_eq!(w[0]["details"]["fromRecoverySignIn"], true);
    let stored: bool = s.dir.sql(|c| {
        c.query_row(
            "SELECT from_recovery FROM account_password_links",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(stored);
}

/// Security review H1: the chain from a recovery session of administrator A
/// (Confirm It Is You, Reset Two-Step of administrator B, a password link for
/// B) ends in a `409`: no link, so no normal session as B. The status greys the
/// button; Withdraw of B's link (made in a normal session) is refused too
/// (M1); a link made from recovery stops working when its person becomes an
/// administrator before it is used. A normal session may still make a link
/// for another administrator.
#[tokio::test]
async fn the_recovery_sign_in_cannot_make_or_withdraw_links_for_an_administrator() {
    const OTHER: &str = "other@example.com";
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(OTHER, USER_PASSWORD).await;
    make_administrator(&s, OTHER);
    s.add_user(USER_EMAIL, USER_PASSWORD).await;

    let mut r_client = recovery_client(&s).await;
    // 1. Confirm It Is You; 2. Reset Two-Step of B (still allowed).
    r_client.confirm_password(ADMIN_PASSWORD).await;
    let r = r_client
        .post(
            &format!("/api/v1/admin/two-step/people/{}/reset", id_of(OTHER)),
            &json!({}),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.body);
    // The panel's state says why before anything is tried.
    let st = r_client.get(&link_path(OTHER)).await;
    assert_eq!(st.status, StatusCode::OK, "{}", st.body);
    assert_eq!(st.json()["refused"], "administrator_from_recovery");
    // 3. A password link for B: 409, nothing made, nothing stopped.
    let r = r_client.post(&link_path(OTHER), &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.code(), "conflict");
    assert!(
        r.body.contains("Not from the recovery sign-in"),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM account_password_links"), 0);
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM password_credentials WHERE stopped_at IS NOT NULL"
        ),
        0
    );
    let mut b = s.client();
    assert_eq!(
        b.login(OTHER, USER_PASSWORD).await.status,
        StatusCode::OK,
        "B's password still works"
    );

    // M1: a link for B made in a normal session cannot be withdrawn from
    // recovery (even with a fresh proof); it keeps working.
    let token = make_token(&mut a, OTHER, &json!({ "stopCurrentPassword": false })).await;
    let w = format!("{}/withdraw", link_path(OTHER));
    let r = r_client.send(Method::POST, &w, None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let mut p = s.client();
    assert_eq!(check(&mut p, &token).await.status, StatusCode::OK);
    // Nor yourself from recovery.
    let admin_id: String = s.dir.sql(|c| {
        c.query_row(
            &format!("SELECT public_id FROM users WHERE email = '{ADMIN_EMAIL}'"),
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    let mine = format!("/api/v1/admin/people/{admin_id}/password-link/withdraw");
    let r = r_client.send(Method::POST, &mine, None, &[]).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // A link made from recovery for a person who is then made an
    // administrator no longer works.
    let token = make_token(&mut r_client, USER_EMAIL, &json!({})).await;
    assert_eq!(check(&mut p, &token).await.status, StatusCode::OK);
    make_administrator(&s, USER_EMAIL);
    assert_eq!(check(&mut p, &token).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        set(&mut p, &token, NEW_PASSWORD).await.status,
        StatusCode::NOT_FOUND
    );
}

// ---------------------------------------------------------------------------
// The server command
// ---------------------------------------------------------------------------

/// `wemailit-server make-password-link <email>` (D11): works on the database
/// while the server runs, actor "server command", no rate limit, refuses
/// nobody, people without a password and blocked people.
#[tokio::test]
async fn the_command_makes_a_link_for_an_administrator() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    add_person_without_password(&s, "mailbox@example.com").await;
    let db = s.dir.database();
    let now = s.clock.now();
    let err = wemailit_server::api::password_links::make_from_command(
        &db,
        "nobody@example.com",
        None,
        true,
        now,
    )
    .unwrap_err();
    assert!(err.to_string().contains("no person"), "{err}");
    let err = wemailit_server::api::password_links::make_from_command(
        &db,
        "mailbox@example.com",
        None,
        true,
        now,
    )
    .unwrap_err();
    assert!(err.to_string().contains("no WeMailIt password"), "{err}");
    assert!(wemailit_server::api::password_links::make_from_command(
        &db,
        "not an address",
        None,
        true,
        now
    )
    .is_err());

    // More than the limits allow from the panel: the command is not limited.
    let mut last = None;
    for _ in 0..4 {
        last = Some(
            wemailit_server::api::password_links::make_from_command(
                &db,
                ADMIN_EMAIL,
                Some("forgot my password"),
                true,
                now,
            )
            .unwrap(),
        );
    }
    let made = last.unwrap();
    assert_eq!(made.email, ADMIN_EMAIL);
    assert!(made.password_stopped);
    assert_eq!(made.expires_at, now + 24 * 3600);
    assert_eq!(
        wemailit_server::api::password_links::link_url("https://webmail.example.com/", &made.token),
        format!(
            "https://webmail.example.com/set-password#{}",
            made.token.as_str()
        )
    );
    // The administrator was signed out and the old password stopped.
    assert_eq!(
        a.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    let mut b = s.client();
    b.ip = "198.51.100.70:7000".parse().unwrap();
    assert_eq!(
        b.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    let mut p = s.client();
    assert_eq!(
        set(&mut p, &made.token, NEW_PASSWORD).await.status,
        StatusCode::NO_CONTENT
    );
    let r = b.login(ADMIN_EMAIL, NEW_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = b.get("/api/v1/account/password-link-notice").await;
    assert_eq!(r.json()["notice"]["madeBy"], "server command");
    let log = audit(&mut b).await;
    let m = entries(&log, "account.password_link_made");
    assert_eq!(m.len(), 4);
    assert_eq!(m[0]["actor"], "server command");
    assert_eq!(m[0]["details"]["reason"], "forgot my password");
    assert!(!serde_json::to_string(&log)
        .unwrap()
        .contains(made.token.as_str()));

    // Blocked: refused.
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET disabled = TRUE WHERE email = 'user@example.com'",
            [],
        )
        .unwrap();
    });
    let err =
        wemailit_server::api::password_links::make_from_command(&db, USER_EMAIL, None, true, now)
            .unwrap_err();
    assert!(err.to_string().contains("blocked"), "{err}");

    // An empty database schema: refused, nothing created.
    let empty = common::TempDir::new();
    assert!(wemailit_server::api::password_links::make_from_command(
        &empty.database(),
        ADMIN_EMAIL,
        None,
        true,
        1
    )
    .is_err());
}
