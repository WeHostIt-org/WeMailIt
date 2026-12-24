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
                "SELECT COUNT(*) FROM sessions WHERE token_hash = convert_to(?1::text, 'UTF8')",
                [token],
                |r| r.get::<i64>(0),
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
    // Other work on the machine only ever adds time, so the fastest of several
    // samples of each is compared, taken in turns. Twelve stay below the known
    // account's budget of 20 checks from new addresses.
    let mut known = Vec::new();
    let mut unknown = Vec::new();
    for i in 0..12 {
        let mut c = s.client();
        c.ip = format!("198.51.100.{i}:1").parse().unwrap();
        let ghost = format!("ghost{i}@example.com");
        let mut pair = [
            ("user@example.com", &mut known),
            (ghost.as_str(), &mut unknown),
        ];
        if i % 2 == 1 {
            pair.reverse();
        }
        for (email, times) in pair {
            let t = Instant::now();
            let r = c.login(email, "Wrong-xxxxxxxx").await;
            times.push(t.elapsed());
            // A password check, not a throttle's refusal (`429`), which is quick.
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{email}: {}", r.body);
            assert_eq!(r.body, wrong.body, "{email}");
        }
    }
    let (k, u) = (*known.iter().min().unwrap(), *unknown.iter().min().unwrap());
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

    // The lock is for this address only: another address still gets in.
    let mut other = s.client();
    other.ip = "198.51.100.200:1".parse().unwrap();
    assert_eq!(
        other.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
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

/// M1: wrong passwords from one address never lock the real person out from another
/// address, for normal sign-in and for the administrator's recovery sign-in.
#[tokio::test]
async fn an_attacker_cannot_lock_the_real_person_out() {
    let s = TestServer::new();
    s.set_up().await;
    let mut atk = s.client();
    atk.ip = "198.51.100.66:1".parse().unwrap();
    for _ in 0..12 {
        let r = atk.login(ADMIN_EMAIL, "Wrong-Password-123").await;
        assert!(
            matches!(
                r.status,
                StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
            ),
            "{}",
            r.body
        );
    }
    // The attacker's own address is locked out of this account, even with the right
    // password (it cannot tell whether a guess was right).
    let r = atk.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // ... and an unknown address behaves exactly the same.
    for _ in 0..5 {
        atk.login("ghost@example.com", "Wrong-Password-123").await;
    }
    let ghost = atk.login("ghost@example.com", "x").await;
    assert_eq!(ghost.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(ghost.body, r.body);

    // The real person, from their own address, signs in.
    let mut me = s.client();
    me.ip = "203.0.113.50:1".parse().unwrap();
    let r = me.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Recovery: an attacker cannot keep it locked either.
    for _ in 0..6 {
        atk.post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": "Wrong-Password-123" }),
        )
        .await;
    }
    let mut rec = s.client();
    rec.ip = "192.0.2.77:1".parse().unwrap();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// M1: guessing from many addresses is limited per account; addresses the person has
/// signed in from before still get through.
#[tokio::test]
async fn guessing_from_many_addresses_is_limited_per_account() {
    let s = TestServer::new();
    s.set_up().await;
    // The administrator has signed in from this address before.
    let mut home = s.client();
    home.ip = "203.0.113.80:1".parse().unwrap();
    assert_eq!(
        home.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );

    // Twenty addresses, one wrong guess each, use up the account's budget.
    for i in 0..20 {
        let mut c = s.client();
        c.ip = format!("198.51.100.{i}:1").parse().unwrap();
        let r = c.login(ADMIN_EMAIL, "Wrong-Password-123").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "guess {i}: {}", r.body);
    }
    let mut fresh = s.client();
    fresh.ip = "198.51.100.200:1".parse().unwrap();
    let r = fresh.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    let wait = r.json()["retryAfterSeconds"].as_i64().unwrap();
    assert!(wait > 0 && wait <= 180, "{wait}");

    // A known address is still verified.
    assert_eq!(
        home.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    // The budget refills slowly.
    s.clock.advance(wait);
    assert_eq!(
        fresh.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
}

/// M1: anonymous failures cannot block an authenticated password change; wrong
/// current passwords are limited per user instead.
#[tokio::test]
async fn password_change_is_not_blocked_by_anonymous_failures() {
    let s = TestServer::new();
    let mut admin = s.set_up().await;
    // The attacker shares the administrator's address (same NAT or proxy bucket).
    let mut atk = s.client();
    for _ in 0..10 {
        atk.login(ADMIN_EMAIL, "Wrong-Password-123").await;
    }
    let r = admin
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "New-Pa55phrase-Moss-Tide" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    admin.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);

    // Wrong current passwords from the session itself are limited.
    for _ in 0..5 {
        let r = admin
            .post(
                "/api/v1/auth/password",
                &json!({ "currentPassword": "Wrong-Password-1", "newPassword": "Other-Pa55phrase-Moss" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let r = admin
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": "New-Pa55phrase-Moss-Tide", "newPassword": "Other-Pa55phrase-Moss" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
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
    // Mailbox Login works once the Mail Server's IMAP endpoint is set (the default
    // setup sets one); `tests/mail.rs` covers the unavailable cases.
    assert_eq!(m["mailboxLogin"]["available"], true);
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

/// M4: a full sign-in hashing lane fails fast instead of queueing without bound,
/// and recovery and password changes have capacity of their own.
#[tokio::test]
async fn busy_sign_in_lane_fails_fast_and_leaves_room_for_recovery_and_password_changes() {
    use wemailit_server::password::{HashLimits, Lane, LaneLimits};
    let s = TestServer::builder()
        .hash_limits(HashLimits {
            login: LaneLimits {
                permits: 1,
                max_waiters: 1,
            },
            max_wait: Duration::from_secs(60),
            ..HashLimits::default()
        })
        .build();
    let mut admin = s.set_up().await;

    // Simulate a flood: the only sign-in permit is taken and one request waits.
    let held = s.state.hasher().reserve(Lane::Login).await.unwrap();
    let hasher = s.state.hasher().clone();
    let waiter = tokio::spawn(async move { hasher.reserve(Lane::Login).await.map(drop) });
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }

    let mut c = s.client();
    c.ip = "198.51.100.30:1".parse().unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), c.login(ADMIN_EMAIL, ADMIN_PASSWORD))
        .await
        .expect("a full lane must answer at once, not queue");
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(r.headers["retry-after"], "2");

    // Recovery and password changes are not affected.
    let mut rec = s.client();
    rec.ip = "192.0.2.40:1".parse().unwrap();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = tokio::time::timeout(
        Duration::from_secs(5),
        admin.post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "New-Pa55phrase-Moss-Tide" }),
        ),
    )
    .await
    .expect("password changes do not wait for the sign-in lane");
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // When the flood ends, sign-in works again.
    drop(held);
    waiter.await.unwrap().unwrap();
    assert_eq!(
        c.login(ADMIN_EMAIL, "New-Pa55phrase-Moss-Tide")
            .await
            .status,
        StatusCode::OK
    );
}

/// M4: a server-wide ceiling on anonymous password checks; an address that signed
/// in to an account before still gets through.
#[tokio::test]
async fn anonymous_password_checks_have_a_server_wide_ceiling() {
    let mut p = wemailit_server::throttle::Policies::default();
    p.unauthenticated_verifications.max = 3;
    let s = TestServer::builder().throttle(&p).build();
    s.set_up().await;
    let mut home = s.client();
    home.ip = "203.0.113.80:1".parse().unwrap();
    assert_eq!(
        home.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    for i in 0..2 {
        let mut c = s.client();
        c.ip = format!("198.51.100.{i}:1").parse().unwrap();
        let r = c
            .login(&format!("g{i}@example.com"), "Wrong-Password-1")
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let mut c = s.client();
    c.ip = "198.51.100.77:1".parse().unwrap();
    let r = c.login("someone@example.com", "Wrong-Password-1").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        home.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    s.clock.advance(60);
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
}

/// M4: IPv6 clients are also counted per /48, so many /64s do not multiply limits.
#[tokio::test]
async fn ipv6_failures_are_also_counted_per_48() {
    let mut p = wemailit_server::throttle::Policies::default();
    p.login_ip_failures.max = 2;
    p.ipv6_wide_factor = 3;
    let s = TestServer::builder().throttle(&p).build();
    s.set_up().await;
    // Three /64s in one /48, two failures each: the /48 allows 2 * 3.
    for net in 0..3 {
        let mut c = s.client();
        c.ip = format!("[2001:db8:7:{net}::1]:1").parse().unwrap();
        for i in 0..2 {
            let r = c.login(&format!("g{net}-{i}@example.com"), "Wrong-1").await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        }
    }
    let mut c = s.client();
    c.ip = "[2001:db8:7:ff::1]:1".parse().unwrap();
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    c.ip = "[2001:db8:8::1]:1".parse().unwrap();
    assert_eq!(
        c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
}

/// M2: a request through a reverse proxy that is not trusted is noticed (and logged
/// once); requests from public addresses or trusted proxies are not.
#[tokio::test]
async fn an_untrusted_reverse_proxy_is_detected() {
    let s = TestServer::new();
    s.set_up().await;
    let login = json!({ "email": "a@example.com", "password": "x" });
    let mut public = s.client();
    public.ip = "198.51.100.3:1".parse().unwrap();
    public
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("x-forwarded-for", "203.0.113.1")],
        )
        .await;
    assert!(
        !s.state.untrusted_proxy_seen(),
        "a client may send anything"
    );
    let mut proxy = s.client();
    proxy.ip = "172.18.0.1:1".parse().unwrap();
    proxy
        .send(Method::POST, "/api/v1/auth/login", Some(&login), &[])
        .await;
    assert!(!s.state.untrusted_proxy_seen(), "no forwarding header");
    proxy
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("x-forwarded-for", "203.0.113.1")],
        )
        .await;
    assert!(s.state.untrusted_proxy_seen());

    let t = TestServer::builder()
        .trusted_proxies("172.16.0.0/12")
        .build();
    t.set_up().await;
    let mut proxy = t.client();
    proxy.ip = "172.18.0.1:1".parse().unwrap();
    proxy
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("x-forwarded-for", "203.0.113.1")],
        )
        .await;
    assert!(!t.state.untrusted_proxy_seen());
}

/// L2: anonymous events have a fixed actor, a cleaned and shortened target,
/// repeats are merged, and the table has a size cap and a retention period.
#[tokio::test]
async fn anonymous_audit_events_are_bounded() {
    let s = TestServer::builder()
        .audit_limits(wemailit_server::store::AuditLimits {
            max_rows: 20,
            retention_days: 30,
        })
        .build();
    let mut admin = s.set_up().await;
    let evil = format!("evil\u{1b}[31m\n{}@example.com", "x".repeat(250));
    for i in 0..3 {
        let mut c = s.client();
        c.ip = format!("198.51.100.{i}:1").parse().unwrap();
        let r = c
            .post(
                "/api/v1/auth/recovery",
                &json!({ "email": evil, "password": "Wrong-Password-1" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    }
    let log = admin.get("/api/v1/admin/audit-log?limit=200").await.json();
    let failed: Vec<&serde_json::Value> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "auth.recovery_failed")
        .collect();
    assert_eq!(failed.len(), 1, "repeats are merged: {failed:#?}");
    let e = failed[0];
    assert_eq!(e["actor"], "anonymous");
    assert_eq!(e["details"]["count"], 3);
    let target = e["details"]["target"].as_str().unwrap();
    assert!(target.chars().count() <= 100, "{target}");
    assert!(!target.chars().any(char::is_control), "{target:?}");

    // Many different targets: anonymous entries use at most half the cap, and the
    // table never exceeds it.
    for i in 0..30 {
        let mut c = s.client();
        c.ip = format!("192.0.2.{i}:1").parse().unwrap();
        c.post(
            "/api/v1/auth/recovery",
            &json!({ "email": format!("t{i}@example.com"), "password": "Wrong-Password-1" }),
        )
        .await;
    }
    let count = |s: &TestServer| {
        let db = s.state.db().clone();
        async move {
            db.call(|c| {
                Ok((
                    wemailit_server::store::audit_count(c)?,
                    c.query_row(
                        "SELECT COUNT(*) FROM audit_log WHERE actor = 'anonymous'",
                        [],
                        |r| r.get::<i64>(0),
                    )?,
                ))
            })
            .await
            .unwrap()
        }
    };
    let (all, anonymous) = count(&s).await;
    assert!(all <= 20, "{all}");
    assert!(anonymous <= 10, "{anonymous}");
    // Administrator actions still have room.
    let r = admin
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "fr", "theme": "dark" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let log = admin.get("/api/v1/admin/audit-log?limit=200").await.json();
    assert!(log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "settings.general.updated"));

    // Entries older than the retention period are deleted.
    s.clock.advance(31 * 86_400);
    let mut again = s.client();
    assert_eq!(
        again.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    let (all, _) = count(&s).await;
    assert_eq!(all, 1, "only the new sign-in remains");
}

/// Turning a sign-in method off ends the sessions signed in with it, except the
/// administrator's own session and recovery sessions.
#[tokio::test]
async fn turning_local_accounts_off_ends_password_sessions() {
    let s = TestServer::new();
    let mut admin = s.set_up().await;
    s.add_user("user@example.com", USER_PASSWORD).await;
    let mut user = s.client();
    assert_eq!(
        user.login("user@example.com", USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let mut other_admin = s.client();
    other_admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let pid = si["singleSignOn"]["providers"][0]["id"].clone();
    let body = json!({
        "localAccounts": { "enabled": false, "twoStepPolicy": "optional" },
        "mailboxLogin": { "enabled": true, "allowedDomains": ["example.com"] },
        "singleSignOn": { "enabled": true, "providers": [{
            "id": pid, "type": "authentik", "buttonName": "Example SSO",
            "issuer": "https://sso.example.com/application/o/wemailit/", "clientId": "wemailit" }] }
    });
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    assert_eq!(
        user.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        other_admin.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        admin.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );
    assert_eq!(rec.get("/api/v1/auth/session").await.status, StatusCode::OK);
    let log = admin.get("/api/v1/admin/audit-log?limit=5").await.json();
    let entry = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "settings.sign_in.updated")
        .unwrap()
        .clone();
    assert_eq!(entry["details"]["sessionsRevoked"], 2);
}
