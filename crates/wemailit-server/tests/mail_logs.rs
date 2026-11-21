//! Log capture for mail: mailbox passwords never reach the log, whether right or
//! wrong, at sign-in, while syncing, or when a stored password is rejected; the
//! words of a search reach neither the log nor the audit log.
//!
//! This file holds a single test because it installs a global `tracing` subscriber
//! (at TRACE level, so the engine's spans and blocking-pool threads are captured).

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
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

#[tokio::test]
async fn mailbox_passwords_never_reach_the_log() {
    let capture = Capture::default();
    let writer = capture.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let (fake, s) = mailfake::start().await;
    let wrong = "Wrong-Mailbox-Password-Zq71";

    // A wrong password, then a right one; sync and read.
    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, wrong).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{id}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Searches: one that finds mail, one that finds nothing, one refused as too
    // long, one with a foreign folder.
    for (body, status) in [
        (
            json!({ "q": format!("Quarterly {SEARCH_WORD}") }),
            StatusCode::OK,
        ),
        (json!({ "q": SEARCH_WORD }), StatusCode::OK),
        (
            json!({ "q": SEARCH_WORD.repeat(20) }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "q": SEARCH_WORD, "folderId": "987654321" }),
            StatusCode::NOT_FOUND,
        ),
        // A body that is not a search request is refused without echoing it.
        (
            json!({ "q": SEARCH_WORD, "unknown": SEARCH_WORD }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let r = c.post("/api/v1/mail/search", &body).await;
        assert_eq!(r.status, status, "{}", r.body);
        assert!(!r.body.contains(SEARCH_WORD), "{}", r.body);
    }

    // Bea signs in; then her mailbox password changes, so the stored one is
    // rejected at the next sync.
    let mut b = s.client();
    assert_eq!(
        b.login_mailbox(BEA, BEA_PASSWORD).await.status,
        StatusCode::OK
    );
    fake.add_user(BEA, "Bea-Changed-Password-x81");
    let accounts = b.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    b.send(
        Method::POST,
        &format!("/api/v1/mail/accounts/{id}/sync"),
        None,
        &[],
    )
    .await;

    let logged = capture.text();
    assert!(
        logged.contains("mail") || logged.contains("imap"),
        "the engine's activity was captured"
    );
    for secret in [ADA_PASSWORD, BEA_PASSWORD, wrong] {
        assert!(
            !logged.contains(secret),
            "a mailbox password reached the log"
        );
    }
    assert!(
        logged.contains("/api/v1/mail/search"),
        "the search requests were captured"
    );
    assert!(
        !logged.contains(SEARCH_WORD),
        "a search word reached the log"
    );
    let audited: i64 = s
        .state
        .db()
        .call(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM audit_log WHERE details LIKE ?1 OR action LIKE ?1",
                [format!("%{SEARCH_WORD}%")],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(audited, 0, "a search word reached the audit log");
}

/// A distinctive search word, looked for in the log.
const SEARCH_WORD: &str = "Zebrafinch7731";
