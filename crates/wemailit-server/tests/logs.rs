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
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;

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

/// Setup answers that are expected, not errors: a refused provider test and a
/// refused detection (no connection made), which log no host.
async fn expected_setup_answers(c: &mut common::Client<'_>) {
    let r = c
        .post(
            "/api/v1/setup/sso/test",
            &json!({ "type": "generic", "issuer": "https://192.0.2.77/" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "address_not_allowed");
    let r = c
        .post(
            "/api/v1/setup/mail-server/detect",
            &json!({ "host": "169.254.169.254" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "address_not_allowed");
    // Look Up with an address it refuses before anything is fetched, and one
    // that reaches the lookup (its names come from the test's table and
    // point to this machine, which a lookup never fetches from): neither
    // address is ever logged.
    let r = c
        .post(
            "/api/v1/setup/mail-server/look-up",
            &json!({ "email": "logged.never@intranet" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = c
        .post(
            "/api/v1/setup/mail-server/look-up",
            &json!({ "email": "looked.up.never.logged@example.test" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["tried"],
        json!([
            { "source": "autoconfig_host", "problem": "unreachable" },
            { "source": "well_known", "problem": "unreachable" },
        ])
    );
}

/// Look Up logs its outcome under a fixed engine owner, and never an
/// address typed for it.
fn lookups_are_logged_without_addresses(logs: &str) {
    assert!(
        !logs.contains("logged.never") && !logs.contains("looked.up.never"),
        "an address typed for Look Up is not logged"
    );
    let looked_up = logs
        .lines()
        .find(|l| l.contains("mail settings looked up"))
        .expect("the lookup's outcome is logged");
    // The engine owner is a fixed label, nothing derived from the setup token.
    assert!(looked_up.contains("owner=setup-lookup"), "{looked_up}");
}

/// A server that prints its setup codes, where Look Up's names point to this
/// machine (which a lookup never fetches from).
fn server() -> TestServer {
    let loopback: std::net::IpAddr = "127.0.0.1".parse().unwrap();
    TestServer::builder()
        .setup_codes_to_log()
        .mail(MailOptions {
            test_hooks: TestHooks::default().with_feed_names(&[
                ("autoconfig.example.test", loopback),
                ("example.test", loopback),
            ]),
            ..MailOptions::default()
        })
        .build()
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

    let s = server();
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
        !logs.contains("192.0.2.77"),
        "a tested provider's host is not logged"
    );
    assert!(
        logs.contains("Detect Settings finished") && logs.contains("address_not_allowed"),
        "the detection's outcome is logged"
    );
    assert!(
        !logs.contains("169.254.169.254"),
        "a detected host is not logged"
    );
    lookups_are_logged_without_addresses(&logs);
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
