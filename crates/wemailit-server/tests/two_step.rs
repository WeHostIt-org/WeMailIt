//! Two-step verification: the pending sign-in, enrolment, codes, recovery codes,
//! trusted browsers, "Confirm It Is You", Account Security, the administrator's
//! settings and resets, Mailbox Login and the server command. Everything goes
//! through the router with the manual clock.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::{
    concrete, default_setup, mailfake, totp, Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD,
    USER_PASSWORD,
};
use serde_json::{json, Value};
use wemailit_server::api::{routes, Access};

const USER_EMAIL: &str = "user@example.com";
const PENDING: &str = "__Host-wemailit_pending";
const SESSION: &str = "__Host-wemailit_session";
const TRUSTED: &str = "__Host-wemailit_trusted";

fn keep_csrf(c: &mut Client<'_>, r: &Res) {
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
}

/// Signs in with a password and expects a pending sign-in (202).
async fn login_pending(c: &mut Client<'_>, email: &str, password: &str) -> Value {
    let r = c
        .post(
            "/api/v1/auth/login",
            &json!({ "email": email, "password": password }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert!(c.cookies.contains_key(PENDING));
    assert!(!c.cookies.contains_key(SESSION));
    keep_csrf(c, &r);
    r.json()
}

async fn logout(c: &mut Client<'_>) {
    let r = c.send(Method::POST, "/api/v1/auth/logout", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    c.csrf = None;
}

/// Turns two-step verification on from Account Security; returns the setup key
/// and the recovery codes. The code used is at the current step.
async fn enrol(c: &mut Client<'_>, password: &str) -> (String, Vec<String>) {
    c.confirm_password(password).await;
    let r = c.post("/api/v1/account/two-step/setup", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    assert_eq!(key.len(), 32, "160 bits in base32");
    let now = c.server.clock.now();
    let r = c
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": totp(&key, now, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let codes: Vec<String> = r.json()["recoveryCodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    (key, codes)
}

/// The next time step: the code just used cannot be used again.
fn next_step(s: &TestServer) {
    s.clock.advance(30);
}

async fn code(c: &mut Client<'_>, key: &str, offset: i64) -> Res {
    let now = c.server.clock.now();
    c.post(
        "/api/v1/auth/two-step/code",
        &json!({ "code": totp(key, now, offset) }),
    )
    .await
}

/// The administrator's client, with two-step verification on.
async fn admin_with_two_step(s: &TestServer) -> (Client<'_>, String, Vec<String>) {
    let mut a = s.set_up().await;
    let (key, codes) = enrol(&mut a, ADMIN_PASSWORD).await;
    (a, key, codes)
}

async fn put_two_step(a: &mut Client<'_>, body: &Value) -> Res {
    a.confirm_password(ADMIN_PASSWORD).await;
    a.put("/api/v1/admin/two-step", body).await
}

/// "Confirm It Is You" with a code (two-step verification on), at the next time
/// step so the code is not one already used.
async fn confirm_code(c: &mut Client<'_>, key: &str) {
    c.server.clock.advance(30);
    let now = c.server.clock.now();
    let r = c
        .post(
            "/api/v1/account/confirm",
            &json!({ "code": totp(key, now, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// As `put_two_step`, for an administrator with two-step verification on.
async fn put_two_step_code(a: &mut Client<'_>, key: &str, body: &Value) -> Res {
    confirm_code(a, key).await;
    a.put("/api/v1/admin/two-step", body).await
}

fn settings(policy: &str) -> Value {
    json!({ "policy": policy, "askAfterMailboxLogin": true, "allowTrustedBrowsers": true })
}

async fn audit_actions(a: &mut Client<'_>) -> Vec<Value> {
    let r = a.get("/api/v1/admin/audit-log?limit=200").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()["entries"].as_array().unwrap().clone()
}

fn db_bytes(s: &TestServer) -> Vec<u8> {
    s.dir.db_bytes()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------------------
// Enrolment at first sign-in
// ---------------------------------------------------------------------------

/// The default setup (two-step asked at first sign-in, policy Administrators
/// Only) gives no session until two-step verification is set up and the
/// recovery codes are saved. Nothing secret is stored in the clear.
#[tokio::test]
async fn setup_requires_enrolment_before_the_first_session() {
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let mut body = default_setup();
    body["administrator"]["twoStepAtFirstSignIn"] = json!(true);
    body["signInMethods"]["localAccounts"]["twoStepPolicy"] = json!("administrators_only");
    let r = c.post("/api/v1/setup/complete", &body).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let p = r.json();
    assert_eq!(p["stage"], "set_up");
    assert_eq!(p["requiredFor"], "administrators");
    assert_eq!(p["trustBrowserOffered"], false);
    assert_eq!(p["expiresAt"], json!(s.clock.now() + 15 * 60));
    let pending = r
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("__Host-wemailit_pending="))
        .unwrap();
    for attr in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
        "Max-Age=900",
    ] {
        assert!(pending.contains(attr), "{attr} missing in {pending}");
    }
    assert!(!c.cookies.contains_key("__Host-wemailit_setup"));
    keep_csrf(&mut c, &r);

    // Not signed in.
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    // A code is not accepted at this stage; finishing is not either.
    let r = c
        .post("/api/v1/auth/two-step/code", &json!({ "code": "123456" }))
        .await;
    assert_eq!(r.code(), "wrong_step");
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step");
    // Confirming before starting.
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": "123456" }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step");

    let r = c.post("/api/v1/auth/two-step/setup", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let setup = r.json();
    let key = setup["setupKey"].as_str().unwrap().to_owned();
    assert_eq!(setup["algorithm"], "SHA1");
    assert_eq!(setup["digits"], 6);
    assert_eq!(setup["period"], 30);
    assert!(setup["otpauthUri"]
        .as_str()
        .unwrap()
        .starts_with("otpauth://totp/WeMailIt:dana%40example.com?secret="));

    // Wrong code.
    let now = s.clock.now();
    let wrong = format!(
        "{:06}",
        (totp(&key, now, 0).parse::<u32>().unwrap() + 1) % 1_000_000
    );
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": wrong }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid_code")
    );
    // Right code: on, recovery codes shown, stage codes.
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, now, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let codes: Vec<String> = r.json()["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    assert!(codes
        .iter()
        .all(|c| c.len() == 11 && c.as_bytes()[5] == b'-'));
    let p = c.get("/api/v1/auth/two-step").await.json();
    assert_eq!(p["stage"], "codes");
    assert_eq!(p["codesReason"], "set_up");
    // Still no session.
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let b = r.json();
    assert_eq!(b["user"]["twoStepEnabled"], true);
    assert_eq!(b["session"]["secondStep"], "code");
    assert_eq!(b["session"]["method"], "local_accounts");
    assert!(c.cookies.contains_key(SESSION));
    assert!(!c.cookies.contains_key(PENDING));
    keep_csrf(&mut c, &r);
    assert_eq!(c.get("/api/v1/auth/session").await.status, StatusCode::OK);
    // The pending sign-in is gone: finishing again does nothing.
    let mut again = s.client();
    again.cookies.insert(PENDING.into(), "x".repeat(43));
    assert_eq!(
        again.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Nothing secret in the database in the clear.
    let db = db_bytes(&s);
    assert!(
        !contains(&db, key.as_bytes()),
        "setup key stored in the clear"
    );
    assert!(
        !contains(&db, &common::base32_decode(&key)),
        "secret stored in the clear"
    );
    for code in &codes {
        assert!(!contains(&db, code.as_bytes()));
        assert!(!contains(&db, code.replace('-', "").as_bytes()));
    }
    // The setup key was in one response only.
    let shown = c.log.iter().filter(|l| l.contains(&key)).count();
    assert_eq!(shown, 1);
}

/// An unconfirmed secret expires with the pending sign-in and never passes.
#[tokio::test]
async fn an_unconfirmed_secret_expires_and_cannot_sign_in() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    put_two_step(&mut a, &settings("administrators_only")).await;
    let mut c = s.client();
    let p = login_pending(&mut c, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["stage"], "set_up");
    let key = c
        .post("/api/v1/auth/two-step/setup", &json!({}))
        .await
        .json()["setupKey"]
        .as_str()
        .unwrap()
        .to_owned();
    s.clock.advance(15 * 60 + 1);
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Signing in again starts over: the old key is not the person's secret.
    let mut c = s.client();
    let p = login_pending(&mut c, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["stage"], "set_up");
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step", "{}", r.body);
}

// ---------------------------------------------------------------------------
// The pending sign-in is not a session
// ---------------------------------------------------------------------------

/// With a pending sign-in cookie (and its CSRF token), every route outside the
/// two-step routes answers exactly as without a cookie; the two-step routes
/// refuse a full session.
#[tokio::test]
async fn a_pending_sign_in_opens_nothing_else() {
    let s = TestServer::new();
    let (mut a, _key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    let mut p = s.client();
    login_pending(&mut p, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let pending_token = p.cookies[PENDING].clone();
    let (_, table) = routes(&s.state);
    let mut checked = 0;
    for r in table
        .iter()
        .filter(|r| !matches!(r.access, Access::Public | Access::PendingSignIn))
    {
        let mut c = s.client();
        c.cookies = p.cookies.clone();
        c.csrf.clone_from(&p.csrf);
        let body = (r.method != Method::GET).then(|| json!({}));
        let res = c
            .send(r.method.clone(), &concrete(r.path, "1"), body.as_ref(), &[])
            .await;
        let ok = match r.access {
            Access::SetupSession => {
                res.status == StatusCode::UNAUTHORIZED || res.status == StatusCode::CONFLICT
            }
            _ => res.status == StatusCode::UNAUTHORIZED && res.code() == "unauthenticated",
        };
        assert!(
            ok,
            "{} {} answered {} {}",
            r.method, r.path, res.status, res.body
        );
        checked += 1;
    }
    assert!(checked > 30);
    // The pending token is not a session token either.
    let mut c = s.client();
    c.cookies.insert(SESSION.into(), pending_token.clone());
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );

    // A full session cannot use the two-step routes.
    let mut full = s.set_up_client_signed_in().await;
    for r in table.iter().filter(|r| r.access == Access::PendingSignIn) {
        let body = (r.method != Method::GET).then(|| json!({}));
        let res = full
            .send(r.method.clone(), &concrete(r.path, "1"), body.as_ref(), &[])
            .await;
        assert_eq!(
            (res.status, res.code().as_str()),
            (StatusCode::UNAUTHORIZED, "unauthenticated"),
            "{} {}",
            r.method,
            r.path
        );
    }
    // Unsafe pending requests need the pending CSRF token, not a session's.
    let mut c = s.client();
    c.cookies.insert(PENDING.into(), pending_token);
    c.csrf.clone_from(&full.csrf);
    let r = c
        .post("/api/v1/auth/two-step/code", &json!({ "code": "123456" }))
        .await;
    assert_eq!(r.code(), "csrf_rejected");
}

impl TestServer {
    /// A second administrator session (password only) for an administrator
    /// without two-step verification.
    async fn set_up_client_signed_in(&self) -> Client<'_> {
        self.add_user("other@example.com", USER_PASSWORD).await;
        let mut c = self.client();
        assert_eq!(
            c.login("other@example.com", USER_PASSWORD).await.status,
            StatusCode::OK
        );
        c
    }
}

/// A pending sign-in lasts 5 minutes; cancelling ends it.
#[tokio::test]
async fn pending_sign_ins_expire_and_can_be_cancelled() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    let p = login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["stage"], "code");
    assert_eq!(p["method"], "local_accounts");
    assert_eq!(p["kind"], "standard");
    assert_eq!(p["expiresAt"], json!(s.clock.now() + 300));
    s.clock.advance(301);
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(!a.cookies.contains_key(PENDING), "expired cookie cleared");

    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .send(Method::POST, "/api/v1/auth/two-step/cancel", None, &[])
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(!a.cookies.contains_key(PENDING));
    a.cookies.insert(PENDING.into(), "y".repeat(43));
    assert_eq!(
        a.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
}

// ---------------------------------------------------------------------------
// Codes
// ---------------------------------------------------------------------------

/// The code window is the current step ±1; a used step is refused; the session
/// records the second step separately from the method.
#[tokio::test]
async fn codes_window_and_replay() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;

    // The enrolment code's step was used: refused as already used.
    let p = login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["trustBrowserOffered"], true);
    let r = code(&mut a, &key, 0).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "code_already_used")
    );
    // Two steps ahead: wrong.
    let r = code(&mut a, &key, 2).await;
    assert_eq!(r.code(), "invalid_code");
    // Malformed: wrong, same answer.
    let r = a
        .post("/api/v1/auth/two-step/code", &json!({ "code": "12a456" }))
        .await;
    assert_eq!(r.code(), "invalid_code");
    // One step ahead (a fast phone clock): accepted.
    let r = code(&mut a, &key, 1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["secondStep"], "code");
    assert_eq!(r.json()["session"]["method"], "local_accounts");
    keep_csrf(&mut a, &r);
    logout(&mut a).await;

    // Later: the previous step is accepted once (a slow phone clock).
    s.clock.advance(90);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = code(&mut a, &key, -1).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut a, &r);
    logout(&mut a).await;
    // ... and a step at or before it is not.
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = code(&mut a, &key, -1).await;
    assert_eq!(r.code(), "code_already_used");
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Five wrong codes in a row lock the account for 30 seconds, doubling; recovery
/// codes count towards the same lock; a right code then still waits.
#[tokio::test]
async fn wrong_codes_lock_the_account_with_backoff() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    for _ in 0..4 {
        let r = code(&mut a, &key, 3).await;
        assert_eq!(r.code(), "invalid_code");
    }
    // The fifth wrong answer is a recovery code.
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": "AAAAA-AAAAA" }),
        )
        .await;
    assert_eq!(r.code(), "invalid_code");
    // Locked, even for the right code, and from another browser.
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["retryAfterSeconds"], 30);
    let mut b = s.client();
    b.ip = "198.51.100.7:1".parse().unwrap();
    login_pending(&mut b, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(
        code(&mut b, &key, 0).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // After the lock, one more wrong code locks for 60 seconds.
    s.clock.advance(30);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(code(&mut a, &key, 3).await.code(), "invalid_code");
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.json()["retryAfterSeconds"], 60);
    s.clock.advance(60);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let log = {
        keep_csrf(&mut a, &r);
        audit_actions(&mut a).await
    };
    assert!(log.iter().any(|e| e["action"] == "two_step.locked"));
}

/// Parallel guesses cannot pass the lock: each is counted before it is checked.
#[tokio::test]
async fn parallel_guesses_are_bounded_by_the_lock() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut clients: Vec<Client<'_>> = (0..8)
        .map(|_| {
            let mut c = s.client();
            c.cookies = a.cookies.clone();
            c.csrf.clone_from(&a.csrf);
            c
        })
        .collect();
    let now = s.clock.now();
    let wrong: Vec<String> = (0..8)
        .map(|i| {
            let right: u32 = totp(&key, now, 0).parse().unwrap();
            format!("{:06}", (right + 1 + i) % 1_000_000)
        })
        .collect();
    let mut it = clients.iter_mut().zip(wrong.iter());
    let mut next = || {
        let (c, w) = it.next().unwrap();
        async move {
            c.post("/api/v1/auth/two-step/code", &json!({ "code": w }))
                .await
        }
    };
    let (r1, r2, r3, r4, r5, r6, r7, r8) = tokio::join!(
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        next(),
        next()
    );
    let all = [r1, r2, r3, r4, r5, r6, r7, r8];
    let checked = all.iter().filter(|r| r.code() == "invalid_code").count();
    let limited = all
        .iter()
        .filter(|r| r.status == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(checked + limited, 8);
    assert!(checked <= 5, "{checked} codes were checked");
}

// ---------------------------------------------------------------------------
// Recovery codes
// ---------------------------------------------------------------------------

/// Recovery codes work once, in any case and spacing, never trust the browser,
/// and are counted; parallel use of one code lets exactly one through.
#[tokio::test]
async fn recovery_codes_are_single_use() {
    let s = TestServer::new();
    let (mut a, _key, codes) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let typed = codes[0].to_lowercase().replace('-', " ");
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": typed }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["recoveryCodesLeft"], 9);
    assert_eq!(
        r.json()["session"]["session"]["secondStep"],
        "recovery_code"
    );
    assert!(!a.cookies.contains_key(TRUSTED));
    a.csrf = r.json()["session"]["csrfToken"].as_str().map(str::to_owned);
    let sec = a.get("/api/v1/account/security").await.json();
    assert_eq!(sec["twoStep"]["recoveryCodesLeft"], 9);
    assert_eq!(sec["sessions"][0]["secondStep"], "recovery_code");
    logout(&mut a).await;

    // Used: refused.
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": codes[0] }),
        )
        .await;
    assert_eq!(r.code(), "invalid_code");

    // Two sign-ins race with the same code: one wins.
    let mut b = s.client();
    login_pending(&mut b, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let body = json!({ "code": codes[1] });
    let (ra, rb) = tokio::join!(
        a.post("/api/v1/auth/two-step/recovery-code", &body),
        b.post("/api/v1/auth/two-step/recovery-code", &body)
    );
    let mut statuses = [ra.status, rb.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY]);
}

/// Making new codes replaces all of them; the last code leads to new codes
/// before the session opens.
#[tokio::test]
async fn new_recovery_codes_replace_the_old_and_the_last_one_asks_for_new() {
    let s = TestServer::new();
    let (mut a, key, old) = admin_with_two_step(&s).await;
    // Needs a code typed just now.
    s.clock.advance(301);
    let r = a
        .post("/api/v1/account/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.code(), "confirm_code_required");
    confirm_code(&mut a, &key).await;
    let r = a
        .post("/api/v1/account/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let new: Vec<String> = serde_json::from_value(r.json()["codes"].clone()).unwrap();
    assert_eq!(new.len(), 10);
    logout(&mut a).await;
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": old[2] }),
        )
        .await;
    assert_eq!(r.code(), "invalid_code", "old codes no longer work");

    // Use nine of the new ones.
    for c in &new[..9] {
        let r = a
            .post("/api/v1/auth/two-step/recovery-code", &json!({ "code": c }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        a.csrf = r.json()["session"]["csrfToken"].as_str().map(str::to_owned);
        logout(&mut a).await;
        login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    }
    // The last one: no session yet, stage codes.
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": new[9] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["recoveryCodesLeft"], 0);
    assert_eq!(r.json()["session"], Value::Null);
    assert!(!a.cookies.contains_key(SESSION));
    let p = a.get("/api/v1/auth/two-step").await.json();
    assert_eq!(p["stage"], "codes");
    assert_eq!(p["codesReason"], "none_left");
    // New codes first.
    let r = a
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step");
    let r = a
        .post("/api/v1/auth/two-step/recovery-codes", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["codes"].as_array().unwrap().len(), 10);
    let r = a
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["secondStep"], "recovery_code");
    keep_csrf(&mut a, &r);
    assert_eq!(
        a.get("/api/v1/account/security").await.json()["twoStep"]["recoveryCodesLeft"],
        10
    );
}

// ---------------------------------------------------------------------------
// Trusted browsers
// ---------------------------------------------------------------------------

/// Trusting a browser skips only the code, for that person, for 30 days; never
/// on the recovery sign-in; forgotten on password change, when the administrator
/// turns it off, one by one or all.
#[tokio::test]
async fn trusted_browser_lifecycle() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let now = s.clock.now();
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, now, 0), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let trusted = r
        .set_cookies()
        .into_iter()
        .find(|c| c.starts_with("__Host-wemailit_trusted="))
        .unwrap();
    for attr in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(trusted.contains(attr), "{attr} missing in {trusted}");
    }
    keep_csrf(&mut a, &r);
    logout(&mut a).await;

    // The password is still needed; the code is not.
    let r = a.login(ADMIN_EMAIL, "Wrong-Password-123").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["secondStep"], "trusted_browser");
    let sec = a.get("/api/v1/account/security").await.json();
    let list = sec["twoStep"]["trustedBrowsers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["thisBrowser"], true);
    assert!(list[0].get("tokenHash").is_none());
    assert_eq!(list[0]["expiresAt"], json!(now + 30 * 24 * 3600));
    logout(&mut a).await;

    // Never on the recovery sign-in.
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(r.json()["trustBrowserOffered"], false);
    a.send(Method::POST, "/api/v1/auth/two-step/cancel", None, &[])
        .await;

    // The trusted cookie does not help another person.
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    u.login(USER_EMAIL, USER_PASSWORD).await;
    let (ukey, _) = enrol(&mut u, USER_PASSWORD).await;
    logout(&mut u).await;
    u.cookies.insert(TRUSTED.into(), a.cookies[TRUSTED].clone());
    let p = login_pending(&mut u, USER_EMAIL, USER_PASSWORD).await;
    assert_eq!(p["stage"], "code");
    let _ = ukey;

    // The administrator turns trusted browsers off: all forgotten.
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.json()["session"]["secondStep"], "trusted_browser");
    let mut off = settings("administrators_only");
    off["allowTrustedBrowsers"] = json!(false);
    let r = put_two_step_code(&mut a, &key, &off).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    logout(&mut a).await;
    let p = login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["trustBrowserOffered"], false);
    next_step(&s);
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        !r.set_cookies()
            .iter()
            .any(|c| c.starts_with("__Host-wemailit_trusted=") && !c.contains("Max-Age=0")),
        "not offered, not set"
    );
    keep_csrf(&mut a, &r);
    let r = put_two_step_code(&mut a, &key, &settings("administrators_only")).await;
    assert_eq!(r.status, StatusCode::OK);

    // Trust again; changing the password forgets it.
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    keep_csrf(&mut a, &r);
    let new_password = "Another-Pa55phrase-Heron-Moss";
    let r = a
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": new_password }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["session"]["secondStep"],
        "code",
        "the new session keeps the second step"
    );
    keep_csrf(&mut a, &r);
    logout(&mut a).await;
    let p = login_pending(&mut a, ADMIN_EMAIL, new_password).await;
    assert_eq!(p["stage"], "code");
    next_step(&s);
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    keep_csrf(&mut a, &r);

    // Forget one; after 30 days a trust ends by itself.
    let sec = a.get("/api/v1/account/security").await.json();
    let id = sec["twoStep"]["trustedBrowsers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        a.delete("/api/v1/account/trusted-browsers/nope")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let r = a
        .delete(&format!("/api/v1/account/trusted-browsers/{id}"))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = a.delete("/api/v1/account/trusted-browsers").await;
    assert_eq!(r.json()["forgotten"], 0);
}

/// A trust ends after 30 days.
#[tokio::test]
async fn trusted_browsers_expire_after_30_days() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    keep_csrf(&mut a, &r);
    logout(&mut a).await;
    s.clock.advance(30 * 24 * 3600 - 60);
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    logout(&mut a).await;
    s.clock.advance(61);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
}

// ---------------------------------------------------------------------------
// Recovery sign-in
// ---------------------------------------------------------------------------

/// The recovery sign-in asks for the second step too, and its session is a
/// recovery session with that second step.
#[tokio::test]
async fn recovery_sign_in_requires_the_second_step() {
    let s = TestServer::new();
    let (mut a, key, codes) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let p = r.json();
    assert_eq!(p["kind"], "recovery");
    assert_eq!(p["method"], "recovery");
    keep_csrf(&mut a, &r);
    next_step(&s);
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery");
    assert_eq!(r.json()["session"]["secondStep"], "code");
    assert!(
        !a.cookies.contains_key(TRUSTED),
        "never trusted on recovery"
    );
    keep_csrf(&mut a, &r);
    // Recovery sessions still cannot open mail.
    assert_eq!(
        a.get("/api/v1/mail/accounts").await.status,
        StatusCode::FORBIDDEN
    );
    logout(&mut a).await;
    // A recovery code works there too.
    let r = a
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    keep_csrf(&mut a, &r);
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": codes[0] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["session"]["kind"], "recovery");
    a.csrf = r.json()["session"]["csrfToken"].as_str().map(str::to_owned);
    let log = audit_actions(&mut a).await;
    assert!(log.iter().any(|e| e["action"] == "auth.recovery_signed_in"
        && e["details"]["secondStep"] == "recovery_code"));
}

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

/// Who must set it up, and when: each policy, effective at the next sign-in.
#[tokio::test]
async fn policies_decide_who_must_enrol_at_the_next_sign_in() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;

    // Optional: nobody is asked.
    let mut u = s.client();
    assert_eq!(
        u.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );

    // Making it stricter needs no proof, making it looser does; both are
    // recorded.
    s.signed_in_long_ago();
    let r = a
        .put("/api/v1/admin/two-step", &settings("administrators_only"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a.put("/api/v1/admin/two-step", &settings("optional")).await;
    assert_eq!(r.code(), "confirm_required");
    let r = a.put("/api/v1/admin/two-step", &settings("everyone")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["policy"], "everyone");
    let people = r.json()["people"].as_array().unwrap().clone();
    assert!(people.iter().all(|p| p["required"] == true));
    // Open sessions are not ended.
    assert_eq!(u.get("/api/v1/auth/session").await.status, StatusCode::OK);
    assert_eq!(a.get("/api/v1/auth/session").await.status, StatusCode::OK);
    // The next sign-in must set it up.
    let mut u2 = s.client();
    let p = login_pending(&mut u2, USER_EMAIL, USER_PASSWORD).await;
    assert_eq!(
        (p["stage"].clone(), p["requiredFor"].clone()),
        (json!("set_up"), json!("everyone"))
    );

    // Administrators only: users are not asked, administrators are.
    put_two_step(&mut a, &settings("administrators_only")).await;
    let mut u3 = s.client();
    assert_eq!(
        u3.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let mut a2 = s.client();
    let p = login_pending(&mut a2, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(p["requiredFor"], "administrators");

    let log = audit_actions(&mut a).await;
    assert!(log
        .iter()
        .any(|e| e["action"] == "settings.two_step.updated"
            && e["details"]["policyBefore"] == "administrators_only"
            && e["details"]["policy"] == "everyone"));
}

/// Turning it off is refused when the policy requires it, and needs a proof.
#[tokio::test]
async fn turning_off_follows_the_policy() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    u.login(USER_EMAIL, USER_PASSWORD).await;
    let (ukey, _) = enrol(&mut u, USER_PASSWORD).await;
    let (key, _) = enrol(&mut a, ADMIN_PASSWORD).await;
    put_two_step_code(&mut a, &key, &settings("administrators_only")).await;

    // Administrator: required.
    confirm_code(&mut a, &key).await;
    let r = a.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "two_step_required")
    );
    let sec = a.get("/api/v1/account/security").await.json();
    assert_eq!(sec["twoStep"]["required"], true);

    // User: allowed, with a proof.
    s.clock.advance(301);
    let r = u.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(r.code(), "confirm_code_required");
    confirm_code(&mut u, &ukey).await;
    let r = u.post("/api/v1/account/two-step/disable", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let sec = u.get("/api/v1/account/security").await.json();
    assert_eq!(sec["twoStep"]["enabled"], false);
    assert_eq!(sec["twoStep"]["recoveryCodesLeft"], Value::Null);
    logout(&mut u).await;
    assert_eq!(
        u.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
}

// ---------------------------------------------------------------------------
// Confirm It Is You
// ---------------------------------------------------------------------------

/// Signing in counts for 8 hours, in that session; after that it is asked, wrong
/// passwords are refused, and a proof lasts 8 hours and stays with its session.
#[tokio::test]
async fn signing_in_counts_for_8_hours_and_is_bound_to_the_session() {
    const LASTS: i64 = 8 * 3600;
    let s = TestServer::new();
    let mut a = s.set_up().await;
    logout(&mut a).await;
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut b = s.client();
    b.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let sec = a.get("/api/v1/account/security").await.json();
    assert_eq!(sec["confirm"]["kind"], "password");
    assert_eq!(
        sec["confirm"]["confirmedUntil"],
        json!(s.clock.now() + LASTS)
    );
    s.clock.advance(LASTS - 1);
    for c in [&mut a, &mut b] {
        let r = c.post("/api/v1/account/two-step/setup", &json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    s.clock.advance(2);
    for c in [&mut a, &mut b] {
        let r = c.post("/api/v1/account/two-step/setup", &json!({})).await;
        assert_eq!(r.code(), "confirm_required");
    }

    let r = a
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": "Wrong-Password-1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.field_errors(), ["password"]);
    let r = a.post("/api/v1/account/confirm", &json!({})).await;
    assert_eq!(r.field_errors(), ["password"]);
    let r = a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(r.json()["confirmedUntil"], json!(s.clock.now() + LASTS));
    // The other session of the same person has no proof from it.
    let r = b.post("/api/v1/account/two-step/setup", &json!({})).await;
    assert_eq!(r.code(), "confirm_required");
    // A setup started in one session cannot be confirmed from another.
    let r = a.post("/api/v1/account/two-step/setup", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b.confirm_password(ADMIN_PASSWORD).await;
    let r = b
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": "123456" }),
        )
        .await;
    assert_eq!(r.code(), "wrong_step");
}

/// A code skipped on a trusted browser does not count, and neither does the
/// recovery sign-in.
#[tokio::test]
async fn a_skipped_code_and_the_recovery_sign_in_do_not_count() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut a, &r);
    let confirmed = |r: Res| r.json()["confirm"]["confirmedUntil"].clone();
    // Typed: it counts.
    let sec = a.get("/api/v1/account/security").await;
    assert_ne!(confirmed(sec), Value::Null);
    logout_any(&mut a).await;
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sec = a.get("/api/v1/account/security").await;
    assert_eq!(confirmed(sec), Value::Null);

    let mut r = s.client();
    let begun = r
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    keep_csrf(&mut r, &begun);
    next_step(&s);
    assert_eq!(code(&mut r, &key, 0).await.status, StatusCode::OK);
    let sec = r.get("/api/v1/account/security").await;
    assert_eq!(confirmed(sec), Value::Null);
}

/// Replacing or turning off the authenticator app and making new recovery codes
/// need a code typed in the last 5 minutes, however fresh the sign-in is.
#[tokio::test]
async fn changing_the_authenticator_app_needs_a_code_each_time() {
    let s = TestServer::new();
    let (mut a, key, codes) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut a, &r);
    let routes = [
        "/api/v1/account/two-step/setup",
        "/api/v1/account/two-step/recovery-codes",
        "/api/v1/account/two-step/disable",
    ];
    for path in routes {
        let r = a.post(path, &json!({})).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "confirm_code_required"),
            "{path}"
        );
    }
    confirm_code(&mut a, &key).await;
    let sec = a.get("/api/v1/account/security").await.json();
    assert_eq!(
        sec["confirm"]["codeConfirmedUntil"],
        json!(s.clock.now() + 300)
    );
    let r = a.post(routes[0], &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.clock.advance(301);
    let r = a.post(routes[1], &json!({})).await;
    assert_eq!(r.code(), "confirm_code_required");
    // A recovery code does as well as one from the app.
    let r = a
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a.post(routes[1], &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// With two-step verification on, a Mailbox Login or single sign-on session
/// confirms with a code; single sign-on without it cannot confirm.
#[tokio::test]
async fn single_sign_on_sessions_confirm_with_a_code_or_not_at_all() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    // A person who signs in with single sign-on, and a session as if they had.
    let token = "sso-session-token-for-the-test-0123456789ab";
    s.state
        .db()
        .call(move |c| {
            let id = wemailit_server::store::insert_user(
                c,
                &wemailit_server::store::NewUser {
                    public_id: "u-sso",
                    email: "sso@example.com",
                    name: "Sso Person",
                    role: wemailit_server::store::Role::User,
                    two_step_setup_required: false,
                },
                1,
            )?;
            wemailit_server::store::insert_session(
                c,
                &wemailit_server::store::NewSession {
                    token_hash: &wemailit_server::crypto::hash_token(token),
                    public_id: "sso-session",
                    user_id: id,
                    kind: wemailit_server::store::SessionKind::Standard,
                    idle_timeout: 3600,
                    expires_at: 1_900_000_000,
                    client_ip: None,
                    method: "sso:example-sso",
                    second_step: wemailit_server::store::SecondStep::None,
                    first_step: "single_sign_on",
                    passkey_id: None,
                    label: "Test",
                    verified_endpoint: None,
                    confirmed_until: 0,
                },
                1_800_000_000,
            )
        })
        .await
        .unwrap();
    let mut c = s.client();
    c.cookies.insert(SESSION.into(), token.into());
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.json()["session"]["method"], "single_sign_on");
    keep_csrf(&mut c, &r);
    let sec = c.get("/api/v1/account/security").await.json();
    assert_eq!(sec["confirm"]["kind"], "unavailable");
    assert_eq!(sec["twoStep"]["askedAfterThisSignIn"], false);
    assert_eq!(sec["password"]["kind"], "single_sign_on");
    let r = c
        .post("/api/v1/account/confirm", &json!({ "password": "x" }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict")
    );

    // Under Everyone, single sign-on people are never required.
    put_two_step(&mut a, &settings("everyone")).await;
    let person = |r: &Res| {
        r.json()["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["email"] == "sso@example.com")
            .unwrap()
            .clone()
    };
    let r = a.get("/api/v1/admin/two-step").await;
    assert_eq!(person(&r)["signsInWith"], "single_sign_on");
    assert_eq!(person(&r)["required"], false);
}

// ---------------------------------------------------------------------------
// Account Security: sessions
// ---------------------------------------------------------------------------

/// The person's sessions: this one first, no tokens; sign out one or all others.
#[tokio::test]
async fn sessions_can_be_listed_and_signed_out() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let mut b = s.client();
    b.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut c = s.client();
    c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    u.login(USER_EMAIL, USER_PASSWORD).await;

    let r = b.get("/api/v1/account/security").await;
    let sessions = r.json()["sessions"].as_array().unwrap().clone();
    assert_eq!(sessions.len(), 3);
    assert_eq!(sessions[0]["current"], true);
    for sess in &sessions {
        let keys: Vec<&String> = sess.as_object().unwrap().keys().collect();
        assert!(
            !keys.iter().any(|k| k.contains("oken") || k.contains("ash")),
            "{keys:?}"
        );
    }
    for cookie in [&a, &b, &c].map(|x| x.session_cookie().unwrap()) {
        assert!(!r.body.contains(&cookie));
    }
    let other = sessions[1]["id"].as_str().unwrap().to_owned();
    let mine = sessions[0]["id"].as_str().unwrap().to_owned();

    // Another person's session id reads as unknown.
    let theirs = u.get("/api/v1/account/security").await.json()["sessions"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        b.delete(&format!("/api/v1/account/sessions/{theirs}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        b.delete(&format!("/api/v1/account/sessions/{mine}"))
            .await
            .status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        b.delete(&format!("/api/v1/account/sessions/{other}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let r = b.delete("/api/v1/account/sessions").await;
    assert_eq!(r.json()["signedOut"], 1);
    assert_eq!(
        a.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(b.get("/api/v1/auth/session").await.status, StatusCode::OK);
    assert_eq!(u.get("/api/v1/auth/session").await.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Administrator resets
// ---------------------------------------------------------------------------

/// Any administrator resets anyone else (also administrators), not themselves;
/// the person is signed out, their trusted browsers forgotten, and it is audited.
#[tokio::test]
async fn administrators_reset_others_but_not_themselves() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    u.login(USER_EMAIL, USER_PASSWORD).await;
    let (ukey, _) = enrol(&mut u, USER_PASSWORD).await;
    logout(&mut u).await;
    next_step(&s);
    login_pending(&mut u, USER_EMAIL, USER_PASSWORD).await;
    let r = u
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&ukey, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    keep_csrf(&mut u, &r);
    let mut u_pending = s.client();
    login_pending(&mut u_pending, USER_EMAIL, USER_PASSWORD).await;

    let people = a.get("/api/v1/admin/two-step").await.json()["people"].clone();
    let me = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["you"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let them = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == USER_EMAIL)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let path = format!("/api/v1/admin/two-step/people/{them}/reset");
    s.signed_in_long_ago();
    let r = a.post(&path, &json!({ "reason": "Lost phone" })).await;
    assert_eq!(r.code(), "confirm_required");
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/admin/two-step/people/{me}/reset"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict")
    );
    let r = a
        .post("/api/v1/admin/two-step/people/nobody/reset", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = a.post(&path, &json!({ "reason": "x".repeat(201) })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = a.post(&path, &json!({ "reason": "Lost phone" })).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);

    // Signed out, pending sign-ins ended, trusted browser forgotten, off.
    assert_eq!(
        u.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        u_pending.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = u.login(USER_EMAIL, USER_PASSWORD).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "optional policy: no second step any more"
    );
    assert_eq!(r.json()["user"]["twoStepEnabled"], false);
    let p = a.get("/api/v1/admin/two-step").await.json()["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == USER_EMAIL)
        .unwrap()
        .clone();
    assert_eq!(p["enabled"], false);
    assert_eq!(p["resetBy"], ADMIN_EMAIL);
    let log = audit_actions(&mut a).await;
    let entry = log
        .iter()
        .find(|e| e["action"] == "two_step.reset")
        .unwrap();
    assert_eq!(entry["actor"], ADMIN_EMAIL);
    assert_eq!(entry["details"]["target"], USER_EMAIL);
    assert_eq!(entry["details"]["reason"], "Lost phone");
    assert_eq!(entry["details"]["fromRecoverySignIn"], false);
}

/// adminrecover-sec L2 (a, b): an administrator with two-step verification on
/// opens a recovery session with a code and confirms with a code (the password
/// is not a proof there), then resets ANOTHER administrator. The reset gives the
/// other administrator no session: they still need their own first step.
#[tokio::test]
async fn a_recovery_session_with_a_second_step_resets_another_administrator() {
    let s = TestServer::new();
    let (_a, key, _) = admin_with_two_step(&s).await;
    // A second administrator, with two-step verification on and a session.
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET role = 'administrator' WHERE email = 'user@example.com'",
            [],
        )
        .unwrap();
    });
    let mut b = s.client();
    let r = b.login(USER_EMAIL, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["user"]["role"], "administrator", "{}", r.body);
    let _ = enrol(&mut b, USER_PASSWORD).await;
    let sessions_of_b = |s: &TestServer| -> i64 {
        s.dir.sql(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM sessions s JOIN users u ON u.id = s.user_id \
                 WHERE u.email = 'user@example.com'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        })
    };
    assert!(sessions_of_b(&s) >= 1);

    // The recovery sign-in, with the code as the second step.
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut r_client, &r);
    next_step(&s);
    let r = code(&mut r_client, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery");
    assert_eq!(r.json()["session"]["secondStep"], "code");
    keep_csrf(&mut r_client, &r);

    let people = r_client.get("/api/v1/admin/two-step").await.json()["people"].clone();
    let b_id = people
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == USER_EMAIL)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reset = format!("/api/v1/admin/two-step/people/{b_id}/reset");

    // No proof yet; and the password is not a proof for this administrator.
    let r = r_client.post(&reset, &json!({})).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    let r = r_client
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.body);
    let r = r_client.post(&reset, &json!({})).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);

    // A code (a later time step than the sign-in's) is the proof.
    confirm_code(&mut r_client, &key).await;
    let r = r_client
        .post(
            &reset,
            &json!({ "reason": "Lost phone, confirmed by call" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);

    // B is signed out, and the reset made no session for B.
    assert_eq!(
        b.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(sessions_of_b(&s), 0);
    // B still needs their own first step: a wrong password is refused, the
    // right one signs in (policy Optional: no second step any more).
    let mut b2 = s.client();
    let r = b2.login(USER_EMAIL, "not the password").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(sessions_of_b(&s), 0);
    let r = b2.login(USER_EMAIL, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["user"]["twoStepEnabled"], false);
    assert_eq!(r.json()["session"]["kind"], "standard");

    // Audited from the recovery sign-in, by the acting administrator.
    let log = audit_actions(&mut r_client).await;
    let entry = log
        .iter()
        .find(|e| e["action"] == "two_step.reset")
        .unwrap();
    assert_eq!(entry["actor"], ADMIN_EMAIL);
    assert_eq!(entry["details"]["target"], USER_EMAIL);
    assert_eq!(entry["details"]["fromRecoverySignIn"], true);
}

// ---------------------------------------------------------------------------
// Mailbox Login
// ---------------------------------------------------------------------------

/// With a second step asked after Mailbox Login, nothing is stored before it is
/// done: no mail password, no mailbox; then the mailbox is added.
#[tokio::test]
async fn mailbox_login_stores_nothing_before_the_second_step() {
    let (_fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    put_two_step(&mut a, &settings("everyone")).await;

    let secrets = |s: &TestServer| {
        let db = s.state.db().clone();
        async move {
            db.call(|c| {
                Ok(c.query_row("SELECT COUNT(*) FROM mail_secrets", [], |r| r.get::<i64>(0))?)
            })
            .await
            .unwrap()
        }
    };
    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(r.json()["method"], "mailbox_login");
    assert_eq!(r.json()["stage"], "set_up");
    keep_csrf(&mut c, &r);
    assert_eq!(secrets(&s).await, 0);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);
    assert_eq!(
        c.get("/api/v1/mail/accounts").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Cancelled: dropped.
    c.send(Method::POST, "/api/v1/auth/two-step/cancel", None, &[])
        .await;
    assert!(s.state.deferred_mailboxes().is_empty());
    assert_eq!(secrets(&s).await, 0);

    // Done: added.
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    keep_csrf(&mut c, &r);
    let key = c
        .post("/api/v1/auth/two-step/setup", &json!({}))
        .await
        .json()["setupKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(secrets(&s).await, 0, "still nothing before the session");
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["method"], "mailbox_login");
    keep_csrf(&mut c, &r);
    assert!(s.state.deferred_mailboxes().is_empty());
    let accounts = c.get("/api/v1/mail/accounts").await;
    assert_eq!(accounts.status, StatusCode::OK, "{}", accounts.body);
    assert_eq!(accounts.json().as_array().unwrap().len(), 1);
    assert_eq!(secrets(&s).await, 1);

    // Confirm It Is You with a code for a Mailbox Login person with two-step on.
    let sec = c.get("/api/v1/account/security").await.json();
    assert_eq!(sec["confirm"]["kind"], "code");
    assert_eq!(sec["password"]["kind"], "mailbox");
    next_step(&s);
    let r = c
        .post(
            "/api/v1/account/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Not asked after Mailbox Login: a session at once.
    let mut not_asked = settings("everyone");
    not_asked["askAfterMailboxLogin"] = json!(false);
    put_two_step(&mut a, &not_asked).await;
    let mut d = s.client();
    let r = d.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["secondStep"], "none");
}

/// A Mailbox Login person without two-step verification confirms with the
/// mailbox password, checked by the mail server.
#[tokio::test]
async fn mailbox_login_confirms_with_the_mailbox_password() {
    let (_fake, s) = mailfake::start().await;
    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        c.get("/api/v1/account/security").await.json()["confirm"]["kind"],
        "mailbox_password"
    );
    let r = c
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": "Wrong-Mailbox-Pw-1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = c
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": mailfake::ADA_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

// ---------------------------------------------------------------------------
// The server command
// ---------------------------------------------------------------------------

/// `wemailit-server reset-two-step` works on the data directory while the server
/// runs: off, signed out, trusted browsers forgotten, audited.
#[tokio::test]
async fn the_reset_command_turns_it_off_while_the_server_runs() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    keep_csrf(&mut a, &r);

    let err = wemailit_server::two_step::reset_from_command(
        &s.dir.database(),
        "nobody@example.com",
        None,
        s.clock.now(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("no person"), "{err}");
    let report = wemailit_server::two_step::reset_from_command(
        &s.dir.database(),
        ADMIN_EMAIL,
        Some("lost phone and codes"),
        s.clock.now(),
    )
    .unwrap();
    assert!(report.was_enabled);
    assert_eq!(
        a.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    // The trusted cookie is still in this browser but the trust is gone; under
    // the default-like policy here (optional) no second step is asked.
    let r = a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["user"]["twoStepEnabled"], false);
    let log = audit_actions(&mut a).await;
    let e = log
        .iter()
        .find(|e| e["action"] == "two_step.reset")
        .unwrap();
    assert_eq!(e["actor"], "server command");
    assert_eq!(e["details"]["reason"], "lost phone and codes");

    // An empty database schema is refused without creating anything.
    let empty = common::TempDir::new();
    assert!(
        wemailit_server::two_step::reset_from_command(&empty.database(), ADMIN_EMAIL, None, 1)
            .is_err()
    );
    let tables: i64 = empty.sql(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM pg_tables WHERE schemaname = current_schema()",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(tables, 0);
    assert!(std::fs::read_dir(empty.path()).unwrap().next().is_none());
}

// ---------------------------------------------------------------------------
// Replacing the app
// ---------------------------------------------------------------------------

/// Setting up a new app while on replaces the secret and keeps the codes.
#[tokio::test]
async fn replacing_the_app_keeps_the_recovery_codes() {
    let s = TestServer::new();
    let (mut a, old_key, codes) = admin_with_two_step(&s).await;
    confirm_code(&mut a, &old_key).await;
    let new_key = a
        .post("/api/v1/account/two-step/setup", &json!({}))
        .await
        .json()["setupKey"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(new_key, old_key);
    // Until confirmed, the old app still works.
    next_step(&s);
    let r = a
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": totp(&new_key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["recoveryCodes"], Value::Null);
    logout(&mut a).await;
    next_step(&s);
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(code(&mut a, &old_key, 0).await.code(), "invalid_code");
    assert_eq!(code(&mut a, &new_key, 0).await.status, StatusCode::OK);
    logout_any(&mut a).await;
    login_pending(&mut a, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = a
        .post(
            "/api/v1/auth/two-step/recovery-code",
            &json!({ "code": codes[3] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn logout_any(c: &mut Client<'_>) {
    let r = c.get("/api/v1/auth/session").await;
    keep_csrf(c, &r);
    logout(c).await;
}

// ---------------------------------------------------------------------------
// What turning it on, replacing the app and Mailbox Login sessions end or need
// ---------------------------------------------------------------------------

/// Turning two-step verification on from Account Security leaves only that
/// session: the person's other sessions and pending sign-ins end.
#[tokio::test]
async fn turning_on_ends_the_other_sessions_and_pending_sign_ins() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    assert_eq!(
        u.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let mut other = s.client();
    assert_eq!(
        other.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
    // Under Everyone, a new sign-in waits for its set-up.
    put_two_step(&mut a, &settings("everyone")).await;
    let mut p = s.client();
    assert_eq!(
        login_pending(&mut p, USER_EMAIL, USER_PASSWORD).await["stage"],
        "set_up"
    );

    enrol(&mut u, USER_PASSWORD).await;
    assert_eq!(u.get("/api/v1/auth/session").await.status, StatusCode::OK);
    assert_eq!(
        other.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        p.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
    // Someone else's session is untouched.
    assert_eq!(a.get("/api/v1/auth/session").await.status, StatusCode::OK);
}

/// Turning it on at a sign-in ends the person's sessions and their other
/// pending sign-ins (which can then set up nothing of their own).
#[tokio::test]
async fn turning_on_at_sign_in_ends_the_other_sessions_and_pending_sign_ins() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut old = s.client();
    assert_eq!(
        old.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
    put_two_step(&mut a, &settings("everyone")).await;
    let mut p1 = s.client();
    login_pending(&mut p1, USER_EMAIL, USER_PASSWORD).await;
    let mut p2 = s.client();
    login_pending(&mut p2, USER_EMAIL, USER_PASSWORD).await;

    let r = p1.post("/api/v1/auth/two-step/setup", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = p1
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        old.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        p2.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        p2.post("/api/v1/auth/two-step/setup", &json!({}))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let r = p1
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Setting up a second step in the sign-in itself proves no more than the
/// mailbox password: it does not count as "Confirm It Is You" for somebody who
/// has a WeMailIt password.
#[tokio::test]
async fn enrolling_after_a_mailbox_password_does_not_confirm() {
    let (_fake, s) = mailfake::start().await;
    s.add_user(mailfake::ADA, USER_PASSWORD).await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = put_two_step(&mut a, &settings("everyone")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut c, &r);
    let r = c.post("/api/v1/auth/two-step/setup", &json!({})).await;
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sec = c.get("/api/v1/account/security").await.json();
    assert_eq!(sec["confirm"]["confirmedUntil"], Value::Null, "{sec}");
}

/// With two-step verification on, "Confirm It Is You" takes a code or a
/// recovery code (used up), never the password alone.
#[tokio::test]
async fn with_two_step_on_only_a_code_or_a_recovery_code_confirms() {
    let s = TestServer::new();
    let (mut a, key, codes) = admin_with_two_step(&s).await;
    assert_eq!(
        a.get("/api/v1/account/security").await.json()["confirm"]["kind"],
        "code"
    );
    s.clock.advance(301);
    let r = a
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["code"]);
    assert_eq!(
        a.post("/api/v1/account/two-step/recovery-codes", &json!({}))
            .await
            .code(),
        "confirm_code_required"
    );

    let r = a
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        a.get("/api/v1/account/security").await.json()["twoStep"]["recoveryCodesLeft"],
        9
    );
    s.clock.advance(301);
    let r = a
        .post("/api/v1/account/confirm", &json!({ "code": codes[0] }))
        .await;
    assert_eq!(r.code(), "invalid_code", "{}", r.body);
    confirm_code(&mut a, &key).await;
}

/// Replacing the authenticator app forgets the trusted browsers and ends the
/// person's other sessions.
#[tokio::test]
async fn replacing_the_app_forgets_trusted_browsers_and_ends_other_sessions() {
    let s = TestServer::new();
    let (mut a, old_key, _) = admin_with_two_step(&s).await;
    let mut t = s.client();
    next_step(&s);
    login_pending(&mut t, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let r = t
        .post(
            "/api/v1/auth/two-step/code",
            &json!({ "code": totp(&old_key, s.clock.now(), 0), "trustBrowser": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let trusted = t.cookies[TRUSTED].clone();
    let browsers = |r: &Res| {
        r.json()["twoStep"]["trustedBrowsers"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(browsers(&a.get("/api/v1/account/security").await), 1);

    confirm_code(&mut a, &old_key).await;
    let r = a.post("/api/v1/account/two-step/setup", &json!({})).await;
    let new_key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let r = a
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": totp(&new_key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        t.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(browsers(&a.get("/api/v1/account/security").await), 0);
    // That browser asks for a code again.
    let mut t2 = s.client();
    t2.cookies.insert(TRUSTED.into(), trusted);
    assert_eq!(
        login_pending(&mut t2, ADMIN_EMAIL, ADMIN_PASSWORD).await["stage"],
        "code"
    );
}

/// A Mailbox Login session of someone who also has a WeMailIt password proves
/// only the mailbox password: changes to the whole person (two-step
/// verification, signing out other sessions) need the WeMailIt password.
#[tokio::test]
async fn a_mailbox_session_needs_the_wemailit_password_for_the_whole_person() {
    let s = TestServer::new();
    s.set_up().await;
    s.add_user(USER_EMAIL, USER_PASSWORD).await;
    let mut u = s.client();
    assert_eq!(
        u.login(USER_EMAIL, USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let token = "mailbox-session-token-for-the-test-0123456789";
    let now = s.clock.now();
    s.state
        .db()
        .call(move |c| {
            let id: i64 =
                c.query_row("SELECT id FROM users WHERE email = ?1", [USER_EMAIL], |r| {
                    r.get(0)
                })?;
            wemailit_server::store::insert_session(
                c,
                &wemailit_server::store::NewSession {
                    token_hash: &wemailit_server::crypto::hash_token(token),
                    public_id: "mailbox-session",
                    user_id: id,
                    kind: wemailit_server::store::SessionKind::Standard,
                    idle_timeout: 3600,
                    expires_at: now + 3600,
                    client_ip: None,
                    method: wemailit_server::store::SESSION_METHOD_MAILBOX,
                    second_step: wemailit_server::store::SecondStep::None,
                    first_step: "mailbox_password",
                    passkey_id: None,
                    label: "Test",
                    verified_endpoint: None,
                    confirmed_until: 0,
                },
                now,
            )
        })
        .await
        .unwrap();
    let mut m = s.client();
    m.cookies.insert(SESSION.into(), token.into());
    let r = m.get("/api/v1/auth/session").await;
    assert_eq!(r.json()["session"]["method"], "mailbox_login");
    keep_csrf(&mut m, &r);
    let sec = m.get("/api/v1/account/security").await.json();
    assert_eq!(sec["confirm"]["kind"], "password");
    // Signing out other sessions only takes access away: never asked.
    let r = m.delete("/api/v1/account/sessions").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signedOut"], 1);
    assert_eq!(
        u.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// Signing in again in a browser that has a session keeps that session until
/// the new sign-in has finished its second step.
#[tokio::test]
async fn a_new_sign_in_keeps_the_old_session_until_it_finishes() {
    let s = TestServer::new();
    let (mut a, key, _) = admin_with_two_step(&s).await;
    let old = a.session_cookie().unwrap();
    let mut probe = s.client();
    probe.cookies.insert(SESSION.into(), old.clone());
    next_step(&s);
    let r = a
        .post(
            "/api/v1/auth/login",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut a, &r);
    assert_eq!(a.session_cookie().as_deref(), Some(old.as_str()));
    assert_eq!(
        probe.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );

    let r = code(&mut a, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_ne!(a.session_cookie().as_deref(), Some(old.as_str()));
    assert_eq!(
        probe.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// A Mailbox Login sign-in that cannot finish (the mail server that checked the
/// password changed meanwhile) checks no code: the code is not used up, and the
/// mailbox password waiting for that sign-in is dropped.
#[tokio::test]
async fn a_sign_in_that_cannot_finish_uses_up_no_code() {
    let (_fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    put_two_step(&mut a, &settings("everyone")).await;
    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut c, &r);
    let key = c
        .post("/api/v1/auth/two-step/setup", &json!({}))
        .await
        .json()["setupKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    next_step(&s);
    let mut d = s.client();
    let r = d.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(r.json()["stage"], "code");
    keep_csrf(&mut d, &r);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);
    // As if the server that checked the password changed between the request
    // reaching the server and its transaction (a race the routes cannot be
    // made to lose on cue).
    s.state
        .db()
        .call(|c| {
            Ok(c.execute(
                "UPDATE pending_sign_ins SET verified_endpoint = 'imap:elsewhere.example:993'",
                [],
            )?)
        })
        .await
        .unwrap();
    let r = code(&mut d, &key, 0).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert!(s.state.deferred_mailboxes().is_empty());
    assert_eq!(
        d.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );

    // The same code still works for the next sign-in.
    let mut e = s.client();
    let r = e.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut e, &r);
    let r = code(&mut e, &key, 0).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// When an administrator's change ends Mailbox Login sign-ins that wait for
/// their second step (here: the server that checks the passwords changed), the
/// mailbox passwords waiting for them are dropped at once.
#[tokio::test]
async fn ended_mailbox_sign_ins_drop_their_waiting_passwords() {
    let (fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    put_two_step(&mut a, &settings("everyone")).await;
    let mut d = s.client();
    let r = d.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut d, &r);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);
    let point = |imap: u16| {
        json!({ "kind": "other",
            "imap": { "host": "127.0.0.1", "port": imap, "security": "tls" },
            "smtp": { "host": "127.0.0.1", "port": fake.port(), "security": "tls" } })
    };
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &point(mailfake::closed_port()),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(s.state.deferred_mailboxes().is_empty());
    assert_eq!(
        d.get("/api/v1/auth/two-step").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// Mailbox passwords waiting for a second step go when their pending sign-in
/// expires, at the next sweep.
#[tokio::test]
async fn waiting_mailbox_passwords_are_swept_with_their_sign_ins() {
    let (_fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    put_two_step(&mut a, &settings("everyone")).await;
    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);
    wemailit_server::api::two_step::sweep_deferred_mailboxes(&s.state)
        .await
        .unwrap();
    assert_eq!(s.state.deferred_mailboxes().len(), 1, "still waiting: kept");
    s.clock.advance(3600);
    wemailit_server::api::two_step::sweep_deferred_mailboxes(&s.state)
        .await
        .unwrap();
    assert!(s.state.deferred_mailboxes().is_empty());
}

/// A Mailbox Login sign-in still waiting for its second step when the
/// administrator sets a new Sieve Host stores the account with the Mail
/// Server as it is when the mailbox is added (the new filter host), not the
/// copy taken when the password was checked.
#[tokio::test]
async fn a_mailbox_added_after_a_new_sieve_host_uses_the_new_host() {
    let (fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    put_two_step(&mut a, &settings("everyone")).await;

    let mut c = s.client();
    let r = c.login_mailbox(mailfake::ADA, mailfake::ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    keep_csrf(&mut c, &r);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);

    // Meanwhile: a separate filter host for the same Mail Server.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other", "privateNetwork": true, "sieveHost": "localhost",
                "imap": { "host": "127.0.0.1", "port": fake.port(), "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": fake.port(), "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(s.state.deferred_mailboxes().len(), 1, "still waiting");

    // The second step is done: the mailbox is added, pointing at the new
    // filter host.
    let key = c
        .post("/api/v1/auth/two-step/setup", &json!({}))
        .await
        .json()["setupKey"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c
        .post(
            "/api/v1/auth/two-step/setup/confirm",
            &json!({ "code": totp(&key, s.clock.now(), 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .post(
            "/api/v1/auth/two-step/finish",
            &json!({ "savedCodes": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    keep_csrf(&mut c, &r);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c.get(&format!("/api/v1/mail/accounts/{id}/filters")).await;
    if r.status == StatusCode::OK {
        let view = r.json();
        assert_eq!(view["host"], "localhost", "{view}");
        assert_eq!(view["port"], 4190, "{view}");
        assert_eq!(view["customServer"], true, "{view}");
    } else {
        // Something else listens on this machine's 4190: still the new host.
        assert_eq!(r.code(), "filter_service_failed", "{}", r.body);
    }
}
