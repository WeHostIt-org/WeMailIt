//! Cross-cutting security properties: headers, CSRF and cross-site checks, body
//! limits, and secrets never leaving the server in plaintext.

mod common;

use axum::http::{Method, StatusCode};
use common::{default_setup, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, API_KEY, CLIENT_SECRET};
use serde_json::json;

#[tokio::test]
async fn security_headers_on_api_and_ui_responses() {
    let s = TestServer::new();
    let mut c = s.client();
    for path in ["/api/v1/health", "/api/v1/nope", "/", "/some/route"] {
        let r = c.get(path).await;
        let h = &r.headers;
        assert_eq!(h["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(h["x-frame-options"], "DENY", "{path}");
        assert_eq!(h["referrer-policy"], "no-referrer", "{path}");
        assert_eq!(h["cross-origin-opener-policy"], "same-origin", "{path}");
        assert_eq!(h["strict-transport-security"], "max-age=31536000", "{path}");
        let csp = h["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
        if path.starts_with("/api/") {
            assert!(csp.starts_with("default-src 'none'"), "{csp}");
            assert_eq!(h["cache-control"], "no-store");
        } else {
            assert!(
                csp.contains("script-src 'self'") && !csp.contains("unsafe"),
                "{csp}"
            );
        }
    }
    let dev = TestServer::builder().insecure_cookies().build();
    let r = dev.client().get("/").await;
    assert!(r.headers.get("strict-transport-security").is_none());
}

#[tokio::test]
async fn cross_site_unsafe_requests_are_refused_even_without_a_session() {
    let s = TestServer::new();
    s.set_up().await;
    let login = json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD });

    let mut c = s.client();
    c.origin = Some("https://evil.example.net".into());
    let r = c.post("/api/v1/auth/login", &login).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.code(), "csrf_rejected");
    c.origin = Some("null".into());
    assert_eq!(
        c.post("/api/v1/auth/login", &login).await.code(),
        "csrf_rejected"
    );

    let mut c = s.client();
    let r = c
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    let r = c
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("sec-fetch-site", "same-site")],
        )
        .await;
    assert_eq!(
        r.code(),
        "csrf_rejected",
        "sibling subdomains are not trusted"
    );

    // Same origin (default ports ignored) works.
    let mut c = s.client();
    c.origin = Some("https://WEBMAIL.example.com:443".into());
    let r = c
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[("sec-fetch-site", "same-origin")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // GET is never blocked by the origin check.
    let mut c = s.client();
    c.origin = Some("https://evil.example.net".into());
    assert_eq!(c.get("/api/v1/auth/methods").await.status, StatusCode::OK);
}

/// L5: the Origin check compares the scheme as well as host and port.
#[tokio::test]
async fn origin_check_compares_the_scheme() {
    let login = json!({ "email": ADMIN_EMAIL, "password": "Wrong-Password-1" });
    let s = TestServer::new();
    s.set_up().await;
    let mut c = s.client();
    for origin in [
        "http://webmail.example.com",
        "http://webmail.example.com:443",
        "ftp://webmail.example.com",
        "wss://webmail.example.com",
    ] {
        c.origin = Some(origin.into());
        let r = c.post("/api/v1/auth/login", &login).await;
        assert_eq!(r.code(), "csrf_rejected", "{origin}");
    }
    c.origin = Some("https://webmail.example.com".into());
    assert_eq!(
        c.post("/api/v1/auth/login", &login).await.status,
        StatusCode::UNAUTHORIZED
    );
    // http is fine on localhost, which browsers treat as secure.
    c.origin = None;
    let r = c
        .send(
            Method::POST,
            "/api/v1/auth/login",
            Some(&login),
            &[
                ("origin", "http://localhost:8080"),
                ("host", "localhost:8080"),
            ],
        )
        .await;
    assert_ne!(r.code(), "csrf_rejected", "{}", r.body);

    // With insecure development cookies, plain http is expected.
    let dev = TestServer::builder().insecure_cookies().build();
    let mut c = dev.client();
    c.origin = Some("http://webmail.example.com".into());
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": dev.code() }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.origin = Some("https://webmail.example.com:80".into());
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": dev.code() }))
        .await;
    assert_eq!(r.code(), "csrf_rejected");
}

/// An existing data directory that others can read is tightened at start.
#[cfg(unix)]
#[tokio::test]
async fn an_existing_open_data_directory_is_tightened() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = common::TempDir::new();
    let dir = tmp.path().join("data");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    wemailit_server::create_data_dir(&dir).unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[tokio::test]
async fn configured_public_origin_is_enforced() {
    let s = TestServer::builder()
        .public_origin("https://mail.example.org")
        .build();
    let mut c = s.client();
    c.origin = Some("https://webmail.example.com".into()); // matches Host, not the public URL
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": s.code() }))
        .await;
    assert_eq!(r.code(), "csrf_rejected");
    c.origin = Some("https://mail.example.org".into());
    let r = c
        .post("/api/v1/setup/session", &json!({ "setupCode": s.code() }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn csrf_token_is_required_and_bound_to_the_session() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let mut b = s.client();
    b.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;

    let body = json!({ "language": "fr", "theme": "light" });
    // Missing.
    let token = a.csrf.take();
    assert_eq!(
        a.put("/api/v1/admin/settings/general", &body).await.code(),
        "csrf_rejected"
    );
    // Another session's token.
    a.csrf = b.csrf.clone();
    assert_eq!(
        a.put("/api/v1/admin/settings/general", &body).await.code(),
        "csrf_rejected"
    );
    // The setup-purpose token of the same cookie value would also differ; a garbage
    // token too.
    a.csrf = Some("x".repeat(43));
    assert_eq!(
        a.put("/api/v1/admin/settings/general", &body).await.code(),
        "csrf_rejected"
    );
    a.csrf = token;
    assert_eq!(
        a.put("/api/v1/admin/settings/general", &body).await.status,
        StatusCode::OK
    );
    // Nothing changed by the refused requests.
    let log = a.get("/api/v1/admin/audit-log").await.json();
    let n = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "settings.general.updated")
        .count();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let s = TestServer::new();
    let mut c = s.client();
    let big = json!({ "email": "a@example.com", "password": "x".repeat(70 * 1024) });
    let r = c.post("/api/v1/auth/login", &big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.code(), "payload_too_large");
}

/// Runs setup, sign-ins, a password change and settings updates, and checks that no
/// response, header or database byte contains a secret in plaintext.
#[tokio::test]
async fn secrets_never_appear_in_responses_or_the_database() {
    let s = TestServer::new();
    let code = s.code();
    let mut c = s.client();
    c.start_setup(&code).await;
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let session_token = c.session_cookie().unwrap();

    c.get("/api/v1/admin/settings/sign-in").await;
    c.get("/api/v1/admin/settings/mail-server").await;
    c.get("/api/v1/admin/audit-log?limit=200").await;
    c.login(ADMIN_EMAIL, "Wrong-Password-Value-1").await;
    let r = c
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "Changed-Pa55phrase-Fern" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    c.get("/api/v1/admin/audit-log?limit=200").await;
    c.get("/api/v1/auth/methods").await;

    let secrets = [
        ADMIN_PASSWORD,
        "Changed-Pa55phrase-Fern",
        "Wrong-Password-Value-1",
        CLIENT_SECRET,
        API_KEY,
        code.as_str(),
        &code.replace('-', ""),
    ];
    for (i, response) in c.log.iter().enumerate() {
        for secret in &secrets {
            assert!(
                !response.contains(secret),
                "response {i} contains a secret: {response}"
            );
        }
    }

    // Database file(s): secrets are encrypted, passwords hashed, tokens hashed.
    let mut dump = Vec::new();
    for entry in std::fs::read_dir(s.dir.path()).unwrap() {
        let p = entry.unwrap().path();
        if p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("server.db")
        {
            dump.extend(std::fs::read(&p).unwrap());
        }
    }
    assert!(dump.len() > 4096);
    let contains = |needle: &str| dump.windows(needle.len()).any(|w| w == needle.as_bytes());
    for secret in secrets.iter().copied().chain([session_token.as_str()]) {
        assert!(
            !contains(secret),
            "database contains {secret:?} in plaintext"
        );
    }
    // Sanity check: non-secret values are there, so the search works.
    assert!(contains("sso.example.com"));
    assert!(contains("$argon2id$v=19$m=19456,t=2,p=1$"));

    // The key file is the only place the key lives, and it is not the database.
    let key = std::fs::read_to_string(s.dir.path().join("secret.key")).unwrap();
    assert!(!contains(key.trim()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["secret.key", "server.db"] {
            let mode = std::fs::metadata(s.dir.path().join(f))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{f} is readable by others: {mode:o}");
        }
    }
}

/// First start with a data directory that does not exist yet, as `main` does it.
#[tokio::test]
async fn first_start_creates_the_data_directory_and_key() {
    let tmp = common::TempDir::new();
    let dir = tmp.path().join("nested").join("data");
    wemailit_server::create_data_dir(&dir).unwrap();
    let keys = wemailit_server::crypto::Keyring::load(&|_| None, &dir).unwrap();
    assert!(matches!(
        keys.origin(),
        wemailit_server::crypto::KeyOrigin::Generated(_)
    ));
    let state =
        wemailit_server::AppState::open(wemailit_server::ServerOptions::new(&dir), keys).unwrap();
    drop(state);
    for f in ["secret.key", "server.db", ".gitignore"] {
        assert!(dir.join(f).is_file(), "{f} missing");
    }
    let ignore = std::fs::read_to_string(dir.join(".gitignore")).unwrap();
    assert!(ignore.lines().any(|l| l == "*"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o077,
            0,
            "data directory is open to others: {mode:o}"
        );
    }
    // A second start loads the same key.
    let again = wemailit_server::crypto::Keyring::load(&|_| None, &dir).unwrap();
    assert!(matches!(
        again.origin(),
        wemailit_server::crypto::KeyOrigin::DataDir(_)
    ));
}

#[tokio::test]
async fn secrets_survive_restart_and_key_mismatch_refuses_to_start() {
    let s = TestServer::new();
    s.set_up().await;
    let dir = {
        let TestServer { dir, .. } = s;
        dir
    };
    // Restart with the same generated key: fine, setup stays complete.
    let s = TestServer::builder().dir(dir).build();
    assert!(
        s.codes.lock().unwrap().is_empty(),
        "no setup code once set up"
    );
    assert_eq!(
        s.client().get("/api/v1/setup/status").await.json()["setupRequired"],
        false
    );
    let dir = {
        let TestServer { dir, .. } = s;
        dir
    };
    // A different key cannot decrypt the stored secrets: refuse to start.
    let other = wemailit_server::crypto::MasterKey::from_bytes(&[9; 32]).unwrap();
    let err = wemailit_server::AppState::open(
        wemailit_server::ServerOptions::new(dir.path()),
        wemailit_server::crypto::Keyring::new(other),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("not configured"), "{err}");

    // Rotation: the old key as "previous" re-encrypts everything under the new one.
    let old = wemailit_server::crypto::Keyring::load(&|_| None, dir.path()).unwrap();
    let old_id = old.current_id().to_owned();
    let text = std::fs::read_to_string(dir.path().join("secret.key")).unwrap();
    let rotated = wemailit_server::crypto::Keyring::new(
        wemailit_server::crypto::MasterKey::from_bytes(&[9; 32]).unwrap(),
    )
    .with_previous(vec![
        wemailit_server::crypto::MasterKey::from_base64(&text).unwrap()
    ]);
    let new_id = rotated.current_id().to_owned();
    let state =
        wemailit_server::AppState::open(wemailit_server::ServerOptions::new(dir.path()), rotated)
            .unwrap();
    let ids = state
        .db()
        .call(|c| wemailit_server::store::secret_key_ids(c))
        .await
        .unwrap();
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().all(|(_, id)| *id == new_id && *id != old_id));
    drop(state);
    // Now the new key alone is enough.
    let alone = wemailit_server::crypto::Keyring::new(
        wemailit_server::crypto::MasterKey::from_bytes(&[9; 32]).unwrap(),
    );
    assert!(wemailit_server::AppState::open(
        wemailit_server::ServerOptions::new(dir.path()),
        alone
    )
    .is_ok());
}
