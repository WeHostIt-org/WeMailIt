//! First-time setup through the router.

mod common;

use axum::http::{Method, StatusCode};
use common::{default_setup, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD};
use serde_json::{json, Value};

#[tokio::test]
async fn status_is_public_and_reports_setup_required() {
    let s = TestServer::new();
    let r = s.client().get("/api/v1/setup/status").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!({ "setupRequired": true }));

    let r = s.client().get("/api/v1/auth/methods").await;
    assert_eq!(r.json()["setupRequired"], true);
    assert_eq!(r.json()["localAccounts"]["enabled"], false);
}

#[tokio::test]
async fn login_before_setup_is_refused() {
    let s = TestServer::new();
    let r = s.client().login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "setup_required");
}

/// The setup actions that need a setup session and end with setup.
const SETUP_POSTS: [&str; 4] = [
    "/api/v1/setup/complete",
    "/api/v1/setup/mail-server/detect",
    "/api/v1/setup/mail-server/look-up",
    "/api/v1/setup/sso/test",
];

#[tokio::test]
async fn happy_path_signs_in_administrator_and_closes_setup() {
    let s = TestServer::new();
    let code = s.code();
    assert_eq!(code.len(), 14, "XXXX-XXXX-XXXX");

    let mut c = s.client();
    let r = c.start_setup(&code).await;
    let cookie = &r.set_cookies()[0];
    assert!(cookie.starts_with("__Host-wemailit_setup="), "{cookie}");
    for attr in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
        "Max-Age=3600",
    ] {
        assert!(cookie.contains(attr), "{attr} missing in {cookie}");
    }

    // Reloading the wizard recovers the CSRF token.
    let r = c.get("/api/v1/setup/session").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["csrfToken"].as_str(), c.csrf.as_deref());

    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["user"]["email"], ADMIN_EMAIL);
    assert_eq!(body["user"]["role"], "administrator");
    assert_eq!(body["user"]["twoStepEnabled"], false);
    assert_eq!(body["session"]["kind"], "standard");
    let cookies = r.set_cookies();
    assert!(cookies
        .iter()
        .any(|c| c.starts_with("__Host-wemailit_session=") && c.contains("SameSite=Lax")));
    assert!(cookies
        .iter()
        .any(|c| c.starts_with("__Host-wemailit_setup=;") && c.contains("Max-Age=0")));
    assert!(c.cookies.contains_key("__Host-wemailit_session"));
    assert!(!c.cookies.contains_key("__Host-wemailit_setup"));
    c.csrf = body["csrfToken"].as_str().map(str::to_owned);

    // Signed in as the administrator.
    let r = c.get("/api/v1/auth/session").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["user"]["name"], "Dana Reyes");

    // Settings were stored as sent, normalised.
    let r = c.get("/api/v1/admin/settings/sign-in").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let si = r.json();
    assert_eq!(si["localAccounts"]["twoStepPolicy"], "optional");
    assert_eq!(
        si["mailboxLogin"]["allowedDomains"],
        json!(["example.com", "example.org"])
    );
    assert_eq!(si["mailboxLogin"]["autoAddMailbox"], true);
    let p = &si["singleSignOn"]["providers"][0];
    assert_eq!(p["slug"], "example-sso");
    assert_eq!(p["redirectPath"], "/auth/oidc/example-sso/callback");
    assert_eq!(p["clientSecretSet"], true);
    assert_eq!(p["scopes"], json!(["openid", "email", "profile"]));
    assert_eq!(p["emailClaim"], "email");
    assert_eq!(p["newPeople"], "create_automatically");
    assert_eq!(p["requireVerifiedEmail"], true);
    assert!(p.get("clientSecret").is_none());
    let r = c.get("/api/v1/admin/settings/mail-server").await;
    assert_eq!(
        r.json(),
        json!({ "mailServer": { "kind": "mailcow", "host": "mail.example.com", "apiKeySet": true, "privateNetwork": false } })
    );

    // Setup is closed for good.
    assert_eq!(
        c.get("/api/v1/setup/status").await.json()["setupRequired"],
        false
    );
    let mut other = s.client();
    let r = other
        .post("/api/v1/setup/session", &json!({ "setupCode": code }))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "setup_completed");
    for path in SETUP_POSTS {
        let r = other.post(path, &json!({})).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{path}");
        assert_eq!(r.code(), "setup_completed", "{path}");
    }
    assert_eq!(
        other.get("/api/v1/setup/session").await.code(),
        "setup_completed"
    );

    // The audit log recorded it.
    let r = c.get("/api/v1/admin/audit-log").await;
    let actions: Vec<String> = r.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        actions.contains(&"setup.completed".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"setup.code_accepted".to_owned()),
        "{actions:?}"
    );
}

#[tokio::test]
async fn code_input_ignores_case_spaces_and_dashes() {
    let s = TestServer::new();
    let code = s.code().to_lowercase().replace('-', " ");
    s.client().start_setup(&format!("  {code} ")).await;
}

#[tokio::test]
async fn wrong_codes_are_counted_and_the_fifth_replaces_the_code() {
    let s = TestServer::new();
    let original = s.code();
    let mut c = s.client();
    for i in 1..=4 {
        let r = c
            .post(
                "/api/v1/setup/session",
                &json!({ "setupCode": "AAAA-AAAA-AAAA" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert_eq!(r.code(), "invalid_setup_code", "attempt {i}");
    }
    // Input that cannot be a code is wrong, but does not count.
    for _ in 0..3 {
        let r = c
            .post("/api/v1/setup/session", &json!({ "setupCode": "x" }))
            .await;
        assert_eq!(r.code(), "invalid_setup_code");
    }
    assert_eq!(s.codes.lock().unwrap().len(), 1, "still the first code");
    let r = c
        .post(
            "/api/v1/setup/session",
            &json!({ "setupCode": "AAAA-AAAA-AAAA" }),
        )
        .await;
    assert_eq!(r.code(), "setup_code_replaced");
    assert_eq!(s.codes.lock().unwrap().len(), 2, "a new code was issued");
    let fresh = s.code();
    assert_ne!(fresh, original);

    // The old code is dead, the new one works (after the pause).
    s.clock.advance(61);
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": original }))
        .await;
    assert_eq!(r.code(), "invalid_setup_code");
    c.start_setup(&fresh).await;
}

#[tokio::test]
async fn setup_code_attempts_are_throttled_per_ip() {
    let s = TestServer::new();
    let mut c = s.client();
    // Malformed codes do not replace the code but do count per address.
    for _ in 0..10 {
        let r = c
            .post("/api/v1/setup/session", &json!({ "setupCode": "AAAA" }))
            .await;
        assert_ne!(r.status, StatusCode::TOO_MANY_REQUESTS);
    }
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": s.code() }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
    assert!(r.headers.get("retry-after").is_some());
    // Another address is not affected.
    c.ip = "198.51.100.7:1".parse().unwrap();
    c.start_setup(&s.code()).await;
}

/// L3 and L4: replacing the code ends open setup sessions; after a replacement codes
/// are not checked for a minute; malformed input never rotates the code.
#[tokio::test]
async fn replacing_the_code_ends_setup_sessions_and_pauses_checks() {
    let s = TestServer::new();
    let mut admin = s.client();
    admin.start_setup(&s.code()).await;
    assert_eq!(
        admin.get("/api/v1/setup/session").await.status,
        StatusCode::OK
    );

    let mut atk = s.client();
    atk.ip = "198.51.100.5:1".parse().unwrap();
    // Garbage, however much of it, does not rotate the code.
    for _ in 0..8 {
        let r = atk
            .post("/api/v1/setup/session", &json!({ "setupCode": "garbage" }))
            .await;
        assert_eq!(r.code(), "invalid_setup_code");
    }
    assert_eq!(s.codes.lock().unwrap().len(), 1);
    atk.ip = "198.51.100.6:1".parse().unwrap();
    for _ in 0..5 {
        atk.post(
            "/api/v1/setup/session",
            &json!({ "setupCode": "AAAA-AAAA-AAAA" }),
        )
        .await;
    }
    assert_eq!(s.codes.lock().unwrap().len(), 2, "replaced once");

    // The setup session opened with the old code is gone.
    let r = admin.get("/api/v1/setup/session").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "setup_session_required");

    // For a minute no code is checked, so the code cannot be rotated again.
    let mut other = s.client();
    other.ip = "192.0.2.99:1".parse().unwrap();
    let r = other
        .post("/api/v1/setup/session", &json!({ "setupCode": s.code() }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let wait = r.json()["retryAfterSeconds"].as_i64().unwrap();
    assert!(wait > 0 && wait <= 60, "{wait}");
    s.clock.advance(wait);
    other.start_setup(&s.code()).await;
    assert_eq!(s.codes.lock().unwrap().len(), 2);
}

/// L1: once set up, setup code attempts are refused without being counted.
#[tokio::test]
async fn completed_setup_does_not_count_setup_code_attempts() {
    let s = TestServer::new();
    s.set_up().await;
    let scope = wemailit_server::throttle::Scope::SetupIpAttempts;
    let before = s.state.throttle().len(scope, s.clock.now());
    let mut c = s.client();
    c.ip = "198.51.100.44:1".parse().unwrap();
    for _ in 0..20 {
        let r = c
            .post(
                "/api/v1/setup/session",
                &json!({ "setupCode": "AAAA-AAAA-AAAA" }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
        assert_eq!(r.code(), "setup_completed");
    }
    assert_eq!(
        s.state.throttle().len(scope, s.clock.now()),
        before,
        "no new address is tracked"
    );
}

#[tokio::test]
async fn restart_issues_a_new_code_and_old_one_stops_working() {
    let s = TestServer::new();
    let first = s.code();
    let dir = s.into_dir();
    let s2 = TestServer::builder().dir(dir).build();
    let second = s2.code();
    assert_ne!(first, second);
    let r = s2
        .client()
        .post("/api/v1/setup/session", &json!({ "setupCode": first }))
        .await;
    assert_eq!(r.code(), "invalid_setup_code");
    s2.client().start_setup(&second).await;
}

#[tokio::test]
async fn setup_endpoints_need_a_setup_session_and_csrf_token() {
    let s = TestServer::new();
    let mut c = s.client();
    for (m, path) in [
        (Method::GET, "/api/v1/setup/session"),
        (Method::POST, "/api/v1/setup/complete"),
        (Method::POST, "/api/v1/setup/mail-server/detect"),
        (Method::POST, "/api/v1/setup/mail-server/look-up"),
        (Method::POST, "/api/v1/setup/sso/test"),
    ] {
        let r = c.send(m, path, Some(&json!({})), &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.code(), "setup_session_required", "{path}");
    }
    c.start_setup(&s.code()).await;
    let token = c.csrf.take();
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.code(), "csrf_rejected");
    c.csrf = Some("wrong".into());
    assert_eq!(
        c.post("/api/v1/setup/complete", &default_setup())
            .await
            .code(),
        "csrf_rejected"
    );
    c.csrf = token;
    assert_eq!(
        c.post("/api/v1/setup/complete", &default_setup())
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn setup_session_expires_after_an_hour() {
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    s.clock.advance(3601);
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.code(), "setup_session_required");
}

#[tokio::test]
async fn concurrent_completion_creates_exactly_one_administrator() {
    let s = TestServer::new();
    let code = s.code();
    let mut clients = Vec::new();
    for i in 0..6u8 {
        let mut c = s.client();
        c.ip = format!("192.0.2.{i}:1").parse().unwrap();
        c.start_setup(&code).await;
        clients.push(c);
    }
    let futures = clients.iter_mut().enumerate().map(|(i, c)| async move {
        let mut body = default_setup();
        body["administrator"]["email"] = json!(format!("admin{i}@example.com"));
        c.post("/api/v1/setup/complete", &body).await
    });
    let results = futures_join_all(futures).await;
    let seen = results
        .iter()
        .map(|r| (r.status, r.code()))
        .collect::<Vec<_>>();
    let ok = results
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    // On a loaded machine a request may be turned away as busy instead: `429
    // rate_limited` (too many password hashes at once) or `503 server_busy` (it
    // waited too long for the database). Those are the only other answers
    // allowed besides the two refusals of a setup that is done, and each must
    // carry its wait.
    let mut busy = 0;
    for r in results.iter().filter(|r| r.status != StatusCode::OK) {
        match (r.status, r.code().as_str()) {
            (StatusCode::CONFLICT, "setup_completed")
            | (StatusCode::UNAUTHORIZED, "setup_session_required") => {}
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
            | (StatusCode::SERVICE_UNAVAILABLE, "server_busy") => {
                assert!(
                    r.headers.contains_key("retry-after"),
                    "a busy answer says when to try again: {seen:?}"
                );
                busy += 1;
            }
            _ => panic!("unexpected answer {}: {seen:?}", r.body),
        }
    }
    let admins = s
        .state
        .db()
        .call(|c| Ok(c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get::<i64>(0))?))
        .await
        .unwrap();
    // Never two administrators, and never two successes.
    assert!(ok <= 1, "{seen:?}");
    assert!(admins <= 1, "{admins} administrators: {seen:?}");
    if busy == 0 {
        // Nobody was turned away: exactly one finished.
        assert_eq!(ok, 1, "{seen:?}");
    }
    // A success always leaves its administrator (a busy answer may come after
    // the one that finished committed, so an administrator without a success
    // is allowed only when some answer was busy).
    if ok == 1 {
        assert_eq!(admins, 1, "{seen:?}");
    }
    if busy < results.len() {
        // At least one request got past being busy: setup is done.
        assert_eq!(admins, 1, "{seen:?}");
    }
}

/// A database that stays busy past `CALL_WAIT` (here: a call that holds the
/// one connection) answers `503 server_busy` with `Retry-After`, the same calm
/// words for every cause, and nothing about the database; once it is free,
/// the same request works again.
#[tokio::test]
async fn a_busy_database_answers_503_server_busy_with_retry_after() {
    let s = TestServer::new();
    let db = s.state.db().clone();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (taken, holding) = tokio::sync::oneshot::channel::<()>();
    let holder = tokio::spawn(async move {
        db.call(move |_| {
            let _ = taken.send(());
            let _ = released.recv();
            Ok(())
        })
        .await
    });
    // The holder has the connection before the request is made.
    holding.await.unwrap();
    let r = s.client().get("/api/v1/setup/status").await;
    release.send(()).unwrap();
    holder.await.unwrap().unwrap();
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
    assert_eq!(r.code(), "server_busy");
    assert_eq!(
        r.headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(r.json()["retryAfterSeconds"], 5);
    assert_eq!(
        r.json()["message"],
        "The server is busy right now. Wait a moment and try again."
    );
    assert!(!r.body.to_lowercase().contains("database"), "{}", r.body);

    let r = s.client().get("/api/v1/setup/status").await;
    assert_eq!(r.status, StatusCode::OK);
}

async fn futures_join_all<F: std::future::Future>(futs: impl Iterator<Item = F>) -> Vec<F::Output> {
    let handles: Vec<_> = futs.collect();
    let mut out = Vec::new();
    // Poll all concurrently on the current task.
    let mut pinned: Vec<_> = handles.into_iter().map(Box::pin).collect();
    let mut results: Vec<Option<F::Output>> = pinned.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (i, f) in pinned.iter_mut().enumerate() {
            if results[i].is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => results[i] = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    out.extend(results.into_iter().map(Option::unwrap));
    out
}

async fn complete_with(s: &TestServer, body: &Value) -> common::Res {
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    c.post("/api/v1/setup/complete", body).await
}

#[tokio::test]
async fn validation_reports_every_problem_and_saves_nothing() {
    let s = TestServer::new();
    let body = json!({
        "administrator": { "name": "  ", "email": "not-an-email", "password": "short" },
        "mailServer": { "kind": "other",
            "imap": { "host": "https://imap.example.org", "port": 993, "security": "tls" },
            "smtp": { "host": "smtp.example.org", "port": 0, "security": "starttls" },
            "davUrl": "http://dav.example.org/" },
        "signInMethods": {
            "localAccounts": { "enabled": false, "selfRegistrationDomains": ["not a domain"] },
            "mailboxLogin": { "enabled": false, "server": "custom" },
            "singleSignOn": { "enabled": true, "providers": [
                { "type": "generic", "buttonName": "", "issuer": "http://sso.example.com", "clientId": "", "scopes": ["email"] },
                { "type": "google", "buttonName": "Google", "issuer": "https://evil.example.com", "clientId": "g", "clientSecret": "s", "emailClaim": "bad claim!" },
                { "id": "made-up", "type": "keycloak", "buttonName": "Google", "issuer": "https://kc.example.com/realms/x?x=1", "clientId": "k" }
            ] }
        }
    });
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    let fields = r.field_errors();
    for f in [
        "administrator.name",
        "administrator.email",
        "administrator.password",
        "mailServer.imap.host",
        "mailServer.smtp.port",
        "mailServer.davUrl",
        "signInMethods.localAccounts.selfRegistrationDomains[0]",
        "signInMethods.mailboxLogin.customImap",
        "signInMethods.singleSignOn.providers[0].buttonName",
        "signInMethods.singleSignOn.providers[0].issuer",
        "signInMethods.singleSignOn.providers[0].clientId",
        "signInMethods.singleSignOn.providers[0].clientSecret",
        "signInMethods.singleSignOn.providers[0].scopes",
        "signInMethods.singleSignOn.providers[1].issuer",
        "signInMethods.singleSignOn.providers[1].emailClaim",
        "signInMethods.singleSignOn.providers[2].id",
        "signInMethods.singleSignOn.providers[2].buttonName",
        "signInMethods.singleSignOn.providers[2].issuer",
    ] {
        assert!(fields.contains(&f.to_owned()), "missing {f} in {fields:#?}");
    }
    // Nothing was saved; setup is still open.
    assert_eq!(
        s.client().get("/api/v1/setup/status").await.json()["setupRequired"],
        true
    );
}

#[tokio::test]
async fn at_least_one_method_and_mailbox_needs_a_mail_server() {
    let s = TestServer::new();
    let mut body = default_setup();
    body["signInMethods"]["localAccounts"]["enabled"] = json!(false);
    body["signInMethods"]["mailboxLogin"]["enabled"] = json!(false);
    body["signInMethods"]["singleSignOn"]["enabled"] = json!(false);
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r.json()["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["code"] == "no_method_enabled"));

    let mut body = default_setup();
    body["mailServer"] = Value::Null;
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r
        .field_errors()
        .contains(&"signInMethods.mailboxLogin.server".to_owned()));

    // A custom IMAP server makes Mailbox Login valid without the mail server step.
    body["signInMethods"]["mailboxLogin"]["server"] = json!("custom");
    body["signInMethods"]["mailboxLogin"]["customImap"] =
        json!({ "host": "imap.example.org", "port": 993, "security": "tls" });
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn sso_only_setup_keeps_the_administrator_password() {
    let s = TestServer::new();
    let mut body = default_setup();
    body["signInMethods"]["localAccounts"]["enabled"] = json!(false);
    body["signInMethods"]["mailboxLogin"]["enabled"] = json!(false);
    body["signInMethods"]["singleSignOn"]["providers"] = json!([
        { "type": "google", "buttonName": "Google", "clientId": "abc.apps.googleusercontent.com", "clientSecret": "x" },
        { "type": "entra_id", "buttonName": "Google", "issuer": "https://login.microsoftonline.com/tid/v2.0/.well-known/openid-configuration", "clientId": "e", "clientSecret": "y" }
    ]);
    // Duplicate button names are refused.
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    body["signInMethods"]["singleSignOn"]["providers"][1]["buttonName"] = json!("Microsoft");
    let r = complete_with(&s, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut admin = s.client();
    let r = admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(r.code(), "method_disabled");
    let r = admin
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    admin.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let ps = &si["singleSignOn"]["providers"];
    assert_eq!(ps[0]["issuer"], "https://accounts.google.com");
    assert_eq!(
        ps[1]["issuer"],
        "https://login.microsoftonline.com/tid/v2.0"
    );
    assert_eq!(ps[1]["emailClaim"], "preferred_username");
}

#[tokio::test]
async fn malformed_bodies_are_rejected_without_echoing_values() {
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let mut body = default_setup();
    body["administrator"]["surprise"] = json!("x");
    let r = c.post("/api/v1/setup/complete", &body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.code(), "invalid_body");
    assert_eq!(r.field_errors(), vec!["administrator.surprise".to_owned()]);

    // A secret sent where a number is expected is not echoed back.
    let mut body = default_setup();
    body["mailServer"] = json!({ "kind": "other",
        "imap": { "host": "imap.example.org", "port": "Leaky-Secret-123", "security": "tls" },
        "smtp": { "host": "smtp.example.org", "port": 465, "security": "tls" } });
    let r = c.post("/api/v1/setup/complete", &body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!r.body.contains("Leaky-Secret-123"), "{}", r.body);

    // Plain-text transport is not an option.
    body["mailServer"]["imap"]["port"] = json!(143);
    body["mailServer"]["imap"]["security"] = json!("none");
    assert_eq!(
        c.post("/api/v1/setup/complete", &body).await.code(),
        "invalid_body"
    );

    let r = c
        .send(
            Method::POST,
            "/api/v1/setup/complete",
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn sso_test_refuses_bad_issuers_and_addresses() {
    // What it finds at a provider: see tests/sso.rs.
    const TEST: &str = "/api/v1/setup/sso/test";
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for body in [
        json!({ "type": "keycloak", "issuer": "http://kc" }),
        json!({ "type": "keycloak" }),
        json!({ "type": "generic", "issuer": "https://user:pw@sso.example.com/" }),
        json!({ "type": "generic", "issuer": "https://sso.example.com/?a=b" }),
        json!({ "type": "generic", "issuer": "https://169.254.169.254/", "privateNetwork": true }),
        json!({ "type": "google", "issuer": "https://sso.example.com/" }),
    ] {
        let r = c.post(TEST, &body).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(r.field_errors(), ["issuer"], "{body}");
    }
    // Refused by the connection rules, so nothing is contacted. These count
    // against the limits of Detect Settings: ten, then no more.
    for i in 0..10 {
        let issuer = [
            "https://127.0.0.1/",
            "https://10.0.0.5/x/",
            "https://192.0.2.1/",
        ][i % 3];
        let r = c
            .post(TEST, &json!({ "type": "generic", "issuer": issuer }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{issuer}: {}", r.body);
        let expected = json!({ "outcome": "address_not_allowed", "publicUrlSet": false });
        assert_eq!(r.json(), expected, "{issuer}");
    }
    let r = c
        .post(
            TEST,
            &json!({ "type": "generic", "issuer": "https://192.0.2.1/" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
}
