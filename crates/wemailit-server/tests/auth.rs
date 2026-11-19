//! Sign-in, sessions, throttling, recovery and roles.

// Scenario tests read best as one sequence with short client names (a, b, c...).
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::json;
use wemailit_server::api::auth::{
    RECOVERY_ABSOLUTE, RECOVERY_IDLE, STANDARD_ABSOLUTE, STANDARD_IDLE,
};

#[tokio::test]
async fn login_sets_a_hardened_cookie_and_session_works() {
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    let r = c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let cookie = &r.set_cookies()[0];
    for attr in [
        "__Host-wemailit_session=",
        "Path=/",
        "HttpOnly",
        "SameSite=Lax",
        "Secure",
    ] {
        assert!(cookie.contains(attr), "{attr} missing in {cookie}");
    }
    let token = c.session_cookie().unwrap();
    assert_eq!(token.len(), 43, "256-bit base64url token");
    let body = r.json();
    assert_eq!(body["session"]["kind"], "standard");
    let now = s.clock.now();
    assert_eq!(body["session"]["expiresAt"], now + STANDARD_ABSOLUTE);
    assert_eq!(body["session"]["idleExpiresAt"], now + STANDARD_IDLE);

    // Email is matched case-insensitively.
    let r = s.client().login(" DANA@Example.COM ", ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);

    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["email"], ADMIN_EMAIL);
    assert_eq!(r.json()["csrfToken"].as_str(), c.csrf.as_deref());

    // The database stores only a hash of the token.
    let found = s
        .state
        .db()
        .call(move |c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM sessions WHERE CAST(token_hash AS TEXT) = ?1",
                [token],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(found, 0);
}

#[tokio::test]
async fn insecure_dev_cookies_drop_secure_and_the_host_prefix() {
    let s = TestServer::builder().insecure_cookies().build();
    let mut c = s.client();
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": s.code() }))
        .await;
    let cookie = &r.set_cookies()[0];
    assert!(cookie.starts_with("wemailit_setup="), "{cookie}");
    assert!(!cookie.contains("Secure"));
    assert!(r.headers.get("strict-transport-security").is_none());
}

#[tokio::test]
async fn failures_are_uniform_for_unknown_users_and_wrong_passwords() {
    let s = TestServer::new();
    s.set_up().await;
    s.add_user("user@example.com", USER_PASSWORD).await;
    let mut c = s.client();

    let wrong = c.login(ADMIN_EMAIL, "Wrong-Password-123").await;
    let unknown = c.login("nobody@example.com", "Wrong-Password-123").await;
    let malformed = c.login("not an email", "Wrong-Password-123").await;
    for r in [&wrong, &unknown, &malformed] {
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert_eq!(r.body, wrong.body);
    }
    assert_eq!(wrong.code(), "invalid_credentials");

    // Recovery: a non-administrator with the right password gets the same answer.
    let r = c
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": "user@example.com", "password": USER_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body, wrong.body);

    // Timing: unknown accounts are verified against a dummy hash, so they take about
    // as long as wrong passwords (lenient bound to stay robust on busy machines).
    let mut known = Vec::new();
    let mut unknown = Vec::new();
    for i in 0..4 {
        let mut c = s.client();
        c.ip = format!("198.51.100.{i}:1").parse().unwrap();
        let t = Instant::now();
        c.login("user@example.com", &format!("Wrong-{i}-xxxxxxxx"))
            .await;
        known.push(t.elapsed());
        let t = Instant::now();
        c.login(&format!("ghost{i}@example.com"), "Wrong-xxxxxxxx")
            .await;
        unknown.push(t.elapsed());
    }
    known.sort();
    unknown.sort();
    let (k, u) = (known[1], unknown[1]);
    assert!(u * 3 >= k && k * 3 >= u, "known {k:?} vs unknown {u:?}");
    assert!(
        u >= Duration::from_millis(1),
        "unknown accounts must still hash"
    );
}

#[tokio::test]
async fn account_lockout_backs_off_and_is_uniform() {
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    for _ in 0..4 {
        assert_eq!(
            c.login(ADMIN_EMAIL, "Wrong-Password-123").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    // Fifth failure locks the account for 30 seconds.
    assert_eq!(
        c.login(ADMIN_EMAIL, "Wrong-Password-123").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(
        r.status,
        StatusCode::TOO_MANY_REQUESTS,
        "correct password refused while locked"
    );
    assert_eq!(r.json()["retryAfterSeconds"], 30);
    assert_eq!(r.headers["retry-after"], "30");
    // Same for an address that does not exist.
    for _ in 0..5 {
        c.login("ghost@example.com", "Wrong-Password-123").await;
    }
    assert_eq!(
        c.login("ghost@example.com", "x").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // Another IP is locked out of this account as well.
    let mut other = s.client();
    other.ip = "198.51.100.200:1".parse().unwrap();
    assert_eq!(
        other.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    s.clock.advance(31);
    // Next failure doubles the lock.
    c.login(ADMIN_EMAIL, "Wrong-Password-123").await;
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.json()["retryAfterSeconds"],
        60
    );
    s.clock.advance(61);
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    // Success resets the counter.
    for _ in 0..4 {
        c.login(ADMIN_EMAIL, "Wrong-Password-123").await;
    }
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );

    // Lockouts are audited.
    let entries = c.get("/api/v1/admin/audit-log?limit=200").await.json();
    assert!(entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "auth.account_locked"));
}

#[tokio::test]
async fn failed_sign_ins_are_throttled_per_ip() {
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    c.ip = "198.51.100.9:1".parse().unwrap();
    // 30 failures per 15 minutes, spread over different accounts.
    for i in 0..30 {
        let r = c
            .login(&format!("ghost{i}@example.com"), "Wrong-Password-123")
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    let r = c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // Other addresses still work; IPv6 addresses are grouped by /64.
    let mut v6 = s.client();
    v6.ip = "[2001:db8::1]:1".parse().unwrap();
    assert_eq!(
        v6.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    s.clock.advance(15 * 60);
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn sessions_expire_when_idle_and_absolutely() {
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;

    // Activity keeps it alive past the idle timeout...
    for _ in 0..3 {
        s.clock.advance(STANDARD_IDLE - 60);
        assert_eq!(c.get("/api/v1/auth/session").await.status, StatusCode::OK);
    }
    // ...but idleness ends it.
    s.clock.advance(STANDARD_IDLE + 1);
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "unauthenticated");
    assert!(r.set_cookies()[0].contains("Max-Age=0"), "cookie cleared");

    // The absolute lifetime ends it even with activity.
    c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut elapsed = 0;
    while elapsed + STANDARD_IDLE / 2 < STANDARD_ABSOLUTE {
        s.clock.advance(STANDARD_IDLE / 2);
        elapsed += STANDARD_IDLE / 2;
        assert_eq!(c.get("/api/v1/auth/session").await.status, StatusCode::OK);
    }
    s.clock.advance(STANDARD_ABSOLUTE - elapsed);
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn sign_in_rotates_the_session_and_logout_revokes_it() {
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let first = c.session_cookie().unwrap();
    c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let second = c.session_cookie().unwrap();
    assert_ne!(first, second);

    // The first token no longer works.
    let mut stale = s.client();
    stale
        .cookies
        .insert("__Host-wemailit_session".into(), first);
    assert_eq!(
        stale.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Logout needs the CSRF token, then revokes the session server-side.
    let token = c.csrf.take();
    let r = c.send(Method::POST, "/api/v1/auth/logout", None, &[]).await;
    assert_eq!(r.code(), "csrf_rejected");
    c.csrf = token;
    let r = c.send(Method::POST, "/api/v1/auth/logout", None, &[]).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(r.set_cookies()[0].contains("Max-Age=0"));
    let mut replay = s.client();
    replay
        .cookies
        .insert("__Host-wemailit_session".into(), second);
    assert_eq!(
        replay.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn password_change_revokes_all_sessions() {
    let s = TestServer::new();
    s.set_up().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut b = s.client();
    b.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;

    let r = a
        .post("/api/v1/auth/password", &json!({ "currentPassword": "Wrong-Password-1", "newPassword": "New-Pa55phrase-Moss-Tide" }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.field_errors(), vec!["currentPassword".to_owned()]);
    let r = a
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "short" }),
        )
        .await;
    assert_eq!(r.field_errors(), vec!["newPassword".to_owned()]);
    let r = a
        .post("/api/v1/auth/password", &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": ADMIN_EMAIL.to_uppercase() }))
        .await;
    assert_eq!(r.field_errors(), vec!["newPassword".to_owned()]);

    let old_a = a.session_cookie().unwrap();
    let r = a
        .post("/api/v1/auth/password", &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "New-Pa55phrase-Moss-Tide" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    assert_ne!(
        a.session_cookie().unwrap(),
        old_a,
        "caller gets a new session"
    );
    assert_eq!(a.get("/api/v1/auth/session").await.status, StatusCode::OK);
    assert_eq!(
        b.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED,
        "other sessions revoked"
    );

    assert_eq!(
        s.client().login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        s.client()
            .login(ADMIN_EMAIL, "New-Pa55phrase-Moss-Tide")
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn recovery_sign_in_is_short_lived_strictly_throttled_and_audited() {
    let s = TestServer::new();
    let mut admin = s.set_up().await;
    // Turn Local Accounts off: normal sign-in stops, recovery keeps working.
    let mut si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    si["localAccounts"]["enabled"] = json!(false);
    let pid = si["singleSignOn"]["providers"][0]["id"].clone();
    let body = json!({
        "localAccounts": si["localAccounts"],
        "mailboxLogin": si["mailboxLogin"],
        "singleSignOn": { "enabled": true, "providers": [{
            "id": pid, "type": "authentik", "buttonName": "Example SSO",
            "issuer": "https://sso.example.com/application/o/wemailit/", "clientId": "wemailit" }] }
    });
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let methods = s.client().get("/api/v1/auth/methods").await.json();
    assert_eq!(methods["localAccounts"]["enabled"], false);
    assert!(
        !methods.to_string().contains("recovery"),
        "recovery is not advertised"
    );

    let mut c = s.client();
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.code(),
        "method_disabled"
    );
    let r = c
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let now = s.clock.now();
    assert_eq!(r.json()["session"]["kind"], "recovery");
    assert_eq!(r.json()["session"]["expiresAt"], now + RECOVERY_ABSOLUTE);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    assert_eq!(
        c.get("/api/v1/admin/settings/sign-in").await.status,
        StatusCode::OK
    );
    s.clock.advance(RECOVERY_IDLE + 1);
    assert_eq!(
        c.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Three wrong recovery passwords lock recovery for this account for a minute.
    let mut atk = s.client();
    atk.ip = "198.51.100.66:1".parse().unwrap();
    for _ in 0..3 {
        let r = atk
            .post(
                "/api/v1/auth/recovery",
                &json!({ "email": ADMIN_EMAIL, "password": "Wrong-Password-123" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = atk
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json()["retryAfterSeconds"], 60);
    // Ten attempts per 15 minutes per IP in total.
    s.clock.advance(61);
    for i in 0..6 {
        atk.post(
            "/api/v1/auth/recovery",
            &json!({ "email": format!("g{i}@example.com"), "password": "x" }),
        )
        .await;
    }
    let r = atk
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);

    let mut admin = s.client();
    let r = admin
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    admin.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let log = admin.get("/api/v1/admin/audit-log").await.json();
    let actions: Vec<&str> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert!(actions.contains(&"auth.recovery_signed_in"), "{actions:?}");
    assert!(actions.contains(&"auth.recovery_failed"), "{actions:?}");
}

#[tokio::test]
async fn users_cannot_use_admin_endpoints() {
    let s = TestServer::new();
    s.set_up().await;
    s.add_user("user@example.com", USER_PASSWORD).await;
    let mut u = s.client();
    let r = u.login("user@example.com", USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["role"], "user");
    for path in [
        "/api/v1/admin/settings/general",
        "/api/v1/admin/settings/sign-in",
        "/api/v1/admin/settings/mail-server",
        "/api/v1/admin/audit-log",
    ] {
        let r = u.get(path).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(r.code(), "forbidden");
    }
    let r = u
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "de" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(u.get("/api/v1/auth/session").await.status, StatusCode::OK);
}

#[tokio::test]
async fn methods_endpoint_is_honest_and_contains_nothing_sensitive() {
    let s = TestServer::new();
    s.set_up().await;
    let r = s.client().get("/api/v1/auth/methods").await;
    assert_eq!(r.status, StatusCode::OK);
    let m = r.json();
    assert_eq!(m["setupRequired"], false);
    assert_eq!(
        m["localAccounts"],
        json!({ "enabled": true, "available": true, "selfRegistration": { "enabled": false, "available": false } })
    );
    assert_eq!(m["mailboxLogin"]["enabled"], true);
    assert_eq!(m["mailboxLogin"]["available"], false);
    assert_eq!(
        m["singleSignOn"]["providers"],
        json!([{ "slug": "example-sso", "buttonName": "Example SSO", "type": "authentik", "available": false }])
    );
    for needle in [
        "sso.example.com",
        "wemailit\"",
        "clientId",
        "mail.example.com",
        "issuer",
    ] {
        assert!(!r.body.contains(needle), "{needle} leaked: {}", r.body);
    }
}
