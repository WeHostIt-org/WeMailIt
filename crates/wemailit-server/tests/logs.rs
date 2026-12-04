//! Log capture: the setup code is the only secret-like value ever logged.
//!
//! This file holds a single test because it installs a global `tracing` subscriber
//! (at TRACE level, so spans and blocking-pool threads are captured too).

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use common::{default_setup, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, API_KEY, CLIENT_SECRET};
use serde_json::json;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capture {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Setup answers that are expected, not errors: "not available yet", and a
/// refused detection (no connection made), which logs its outcome only.
async fn expected_setup_answers(c: &mut common::Client<'_>) {
    let r = c
        .post("/api/v1/setup/sso/test", &json!({ "type": "google" }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED);
    let r = c
        .post(
            "/api/v1/setup/mail-server/detect",
            &json!({ "host": "169.254.169.254" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "address_not_allowed");
    // Look Up with an address it refuses before anything is fetched (no
    // name is looked up): the address is never logged.
    let r = c
        .post(
            "/api/v1/setup/mail-server/look-up",
            &json!({ "email": "logged.never@intranet" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
}

#[tokio::test]
async fn logs_contain_the_setup_code_and_nothing_else_secret() {
    let capture = Capture::default();
    let writer = capture.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let s = TestServer::builder().setup_codes_to_log().build();
    let logged = capture.text();
    let line = logged
        .lines()
        .find(|l| l.contains("Setup Code: "))
        .expect("setup code is printed to the log");
    assert!(line.contains("WARN"), "{line}");
    let code: String = line
        .split("Setup Code: ")
        .nth(1)
        .unwrap()
        .chars()
        .take(14)
        .collect();

    let mut c = s.client();
    // Five wrong codes: a new code is printed.
    for _ in 0..5 {
        c.post(
            "/api/v1/setup/session",
            &json!({ "setupCode": "AAAA-AAAA-AAAA" }),
        )
        .await;
    }
    // Codes are not checked for a minute after a replacement.
    s.clock.advance(61);
    let second_line = capture
        .text()
        .lines()
        .filter(|l| l.contains("Setup Code: "))
        .nth(1)
        .expect("replacement code is printed")
        .to_owned();
    let code2: String = second_line
        .split("Setup Code: ")
        .nth(1)
        .unwrap()
        .chars()
        .take(14)
        .collect();
    assert_ne!(code, code2);

    c.start_setup(&code2).await;
    expected_setup_answers(&mut c).await;
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let token = c.session_cookie().unwrap();
    c.login(ADMIN_EMAIL, "Wrong-Password-For-Logs").await;
    for _ in 0..5 {
        c.login("ghost@example.com", "Ghost-Password-For-Logs")
            .await;
    }
    c.post(
        "/api/v1/auth/password",
        &json!({ "currentPassword": ADMIN_PASSWORD, "newPassword": "Changed-Pa55phrase-Logs" }),
    )
    .await;
    // An internal error path and a rejected body.
    c.post(
        "/api/v1/setup/complete",
        &json!({ "administrator": { "password": ADMIN_PASSWORD } }),
    )
    .await;

    let logs = capture.text();
    assert!(logs.contains("sign-in locked"), "lockouts are logged");
    assert!(
        logs.contains("answered 501"),
        "the 501 is logged at a lower level"
    );
    assert!(
        logs.contains("Detect Settings finished") && logs.contains("address_not_allowed"),
        "the detection's outcome is logged"
    );
    assert!(
        !logs.contains("169.254.169.254"),
        "a detected host is not logged"
    );
    assert!(
        !logs.contains("logged.never"),
        "an address typed for Look Up is not logged"
    );
    let errors: Vec<&str> = logs.lines().filter(|l| l.contains(" ERROR ")).collect();
    assert!(errors.is_empty(), "unexpected ERROR lines: {errors:#?}");
    for secret in [
        ADMIN_PASSWORD,
        "Wrong-Password-For-Logs",
        "Ghost-Password-For-Logs",
        "Changed-Pa55phrase-Logs",
        CLIENT_SECRET,
        API_KEY,
        token.as_str(),
    ] {
        assert!(!logs.contains(secret), "log contains {secret:?}:\n{logs}");
    }
    // Each setup code appears exactly once: where it was deliberately printed.
    assert_eq!(logs.matches(&code).count(), 1);
    assert_eq!(logs.matches(&code2).count(), 1);
}
