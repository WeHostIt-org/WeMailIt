//! Detect Settings during first-time setup (`POST /setup/mail-server/detect`).
//!
//! Without test hooks the engine's detection runs with its production rules,
//! so every refusal below is the real one (no connection is made for an IP
//! literal that is refused). The found / partial / nothing cases use the
//! engine's fakes on `127.0.0.1` through `TestHooks::with_detect_ports`, the
//! only way loopback is ever contacted.

mod common;

use axum::http::StatusCode;
use common::{default_setup, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeContacts, FakeImap};
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;
use wemailit_server::throttle::{Policies, Scope, WindowLimit};

const DETECT: &str = "/api/v1/setup/mail-server/detect";

fn services(body: &Value) -> [String; 4] {
    ["imap", "smtp", "sieve", "dav"].map(|s| body[s]["result"].as_str().unwrap().to_owned())
}

/// A detection of a documentation address (refused, nothing contacted).
async fn detect(c: &mut common::Client<'_>) -> common::Res {
    c.post(DETECT, &json!({ "host": "192.0.2.1" })).await
}

/// The setup audit rows of Detect Settings, read as the administrator after
/// setup completes.
async fn detection_rows(c: &mut common::Client<'_>) -> Vec<Value> {
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = c.get("/api/v1/admin/audit-log").await;
    r.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "setup.mail_server_detected")
        .cloned()
        .collect()
}

/// A listener on 127.0.0.1 that accepts connections and never says anything.
async fn silent_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            open.push(tcp);
        }
    });
    port
}

/// A port on 127.0.0.1 where nothing listens for the rest of the test run:
/// bound, never listening, so no other test's listener can take it.
fn held_closed_port() -> u16 {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    std::mem::forget(socket);
    port
}

#[tokio::test]
async fn refused_hosts_are_not_contacted_and_answer_a_fixed_outcome() {
    // More attempts than the default allowance; the limits have their own test.
    let roomy = WindowLimit {
        max: 100,
        window: 900,
    };
    let p = Policies {
        setup_detect_session: roomy,
        setup_detect_ip: roomy,
        setup_detect_global: roomy,
        ..Policies::default()
    };
    let s = TestServer::builder().throttle(&p).build();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for (host, private_network, outcome) in [
        // Loopback, in every spelling.
        ("127.0.0.1", false, "address_not_allowed"),
        ("127.0.0.1", true, "address_not_allowed"),
        ("::1", true, "address_not_allowed"),
        ("::ffff:127.0.0.1", true, "address_not_allowed"),
        ("0.0.0.0", true, "address_not_allowed"),
        // Link-local and cloud metadata (also NAT64-mapped).
        ("169.254.169.254", true, "address_not_allowed"),
        ("169.254.10.1", true, "address_not_allowed"),
        ("fe80::1", true, "address_not_allowed"),
        ("100.100.100.200", true, "address_not_allowed"),
        ("64:ff9b::a9fe:a9fe", true, "address_not_allowed"),
        // The local-use NAT64 form of loopback.
        ("64:ff9b:1::7f00:1", true, "address_not_allowed"),
        // Shared, documentation and multicast ranges.
        ("100.64.0.1", true, "address_not_allowed"),
        ("192.0.2.10", true, "address_not_allowed"),
        ("224.0.0.1", true, "address_not_allowed"),
        // Private ranges need the administrator's private-network statement.
        ("10.0.0.5", false, "private_network_needed"),
        ("192.168.1.20", false, "private_network_needed"),
        ("172.16.0.9", false, "private_network_needed"),
        ("fd00::5", false, "private_network_needed"),
    ] {
        let r = c
            .post(
                DETECT,
                &json!({ "host": host, "privateNetwork": private_network }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{host}: {}", r.body);
        let body = r.json();
        assert_eq!(body["outcome"], outcome, "{host}");
        assert_eq!(services(&body), ["not_checked"; 4].map(str::to_owned));
        // Fixed Mailcow ports and security, never anything else.
        assert_eq!(body["imap"]["port"], 993);
        assert_eq!(body["imap"]["security"], "tls");
        assert_eq!(body["smtp"]["port"], 587);
        assert_eq!(body["smtp"]["security"], "starttls");
        assert_eq!(body["sieve"]["port"], 4190);
        assert_eq!(body["sieve"]["security"], "starttls");
        assert_eq!(body["dav"]["port"], 443);
        assert_eq!(body["dav"]["security"], "https");
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(
            keys.len(),
            6,
            "host, outcome and four services only: {keys:?}"
        );
    }
}

#[tokio::test]
async fn hosts_with_ports_paths_or_schemes_are_refused() {
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for host in [
        "https://mail.example.com",
        "mail.example.com:8080",
        "mail.example.com/SOGo",
        "",
        "mail example.com",
        "1.2.3",
        "user@mail.example.com",
    ] {
        let r = c.post(DETECT, &json!({ "host": host })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{host}");
        assert_eq!(r.field_errors(), ["host"], "{host}");
    }
    // Callers cannot choose ports, paths or anything else.
    for body in [
        json!({ "host": "mail.example.com", "port": 25 }),
        json!({ "host": "mail.example.com", "path": "/admin" }),
        json!({ "host": "mail.example.com", "apiKey": "x" }),
    ] {
        let r = c.post(DETECT, &body).await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.status
        );
    }
}

#[tokio::test]
async fn detection_needs_the_setup_session_and_csrf_and_ends_with_setup() {
    let s = TestServer::new();
    let mut c = s.client();
    let r = c.post(DETECT, &json!({ "host": "192.0.2.1" })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "setup_session_required");

    c.start_setup(&s.code()).await;
    let token = c.csrf.take();
    let r = c.post(DETECT, &json!({ "host": "192.0.2.1" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.code(), "csrf_rejected");
    c.csrf = Some("wrong".into());
    assert_eq!(
        c.post(DETECT, &json!({ "host": "192.0.2.1" })).await.code(),
        "csrf_rejected"
    );
    c.csrf = token;
    assert_eq!(
        c.post(DETECT, &json!({ "host": "192.0.2.1" })).await.status,
        StatusCode::OK
    );

    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    // Signed in as the administrator, the setup route is closed.
    let r = c.post(DETECT, &json!({ "host": "192.0.2.1" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "setup_completed");

    // Each attempt was recorded, with its outcome and the client address.
    let r = c.get("/api/v1/admin/audit-log").await;
    let entries: Vec<Value> = r.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "setup.mail_server_detected")
        .cloned()
        .collect();
    assert_eq!(entries.len(), 1, "only the allowed attempt ran");
    let e = &entries[0];
    assert_eq!(e["actor"], "setup");
    assert_eq!(e["clientIp"], "203.0.113.10");
    assert_eq!(e["details"]["host"], "192.0.2.1");
    assert_eq!(e["details"]["outcome"], "address_not_allowed");
    assert_eq!(e["details"]["imap"], "not_checked");
}

#[tokio::test]
async fn detections_are_rate_limited_per_session_address_and_server_wide() {
    let limit = |max| WindowLimit { max, window: 900 };
    let p = Policies {
        setup_detect_session: limit(3),
        setup_detect_ip: limit(2),
        setup_detect_global: limit(4),
        ..Policies::default()
    };
    let s = TestServer::builder().throttle(&p).build();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for _ in 0..2 {
        assert_eq!(detect(&mut c).await.status, StatusCode::OK);
    }
    // The address's allowance is used up.
    let r = detect(&mut c).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
    assert!(r.json()["retryAfterSeconds"].as_i64().unwrap() > 0);
    assert!(r.headers.contains_key("retry-after"));

    // The same setup session from another address: one more, then the
    // session's own allowance (3) ends. The refused attempt used up nothing
    // of the new address's allowance.
    c.ip = std::net::SocketAddr::from(([198, 51, 100, 7], 40000));
    assert_eq!(detect(&mut c).await.status, StatusCode::OK);
    assert_eq!(detect(&mut c).await.status, StatusCode::TOO_MANY_REQUESTS);

    // Another setup session from that address still has its allowance (the
    // address has one left): the first one could not take it.
    let mut other = s.client();
    other.ip = std::net::SocketAddr::from(([198, 51, 100, 7], 40000));
    other.start_setup(&s.code()).await;
    assert_eq!(detect(&mut other).await.status, StatusCode::OK);

    // The server-wide allowance (4) is now used up: a third address is
    // refused, and that refusal counts against neither its address nor its
    // session.
    let now = s.clock.now();
    let addresses = s.state.throttle().len(Scope::SetupDetectIp, now);
    let sessions = s.state.throttle().len(Scope::SetupDetectSession, now);
    let mut third = s.client();
    third.ip = std::net::SocketAddr::from(([198, 51, 100, 8], 40000));
    third.start_setup(&s.code()).await;
    assert_eq!(
        detect(&mut third).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(s.state.throttle().len(Scope::SetupDetectIp, now), addresses);
    assert_eq!(
        s.state.throttle().len(Scope::SetupDetectSession, now),
        sessions
    );

    // The window passes.
    s.clock.advance(901);
    assert_eq!(detect(&mut c).await.status, StatusCode::OK);
}

#[test]
fn the_default_limits_leave_room_for_the_administrator() {
    // One setup session or one address can use at most a tenth of the
    // server-wide allowance.
    let p = Policies::default();
    assert_eq!(p.setup_detect_session.max, 10);
    assert_eq!(p.setup_detect_ip.max, 10);
    assert_eq!(p.setup_detect_global.max, 100);
    assert!(p.setup_detect_global.max >= 10 * p.setup_detect_session.max);
    assert!(p.setup_detect_global.max >= 10 * p.setup_detect_ip.max);
}

#[tokio::test]
async fn one_detection_at_a_time() {
    let s = TestServer::new();
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    // Two detections running elsewhere fill the server-wide cap.
    let first = s.state.claim_setup_detection([1; 32]).unwrap();
    assert!(
        s.state.claim_setup_detection([1; 32]).is_none(),
        "one per session"
    );
    let second = s.state.claim_setup_detection([2; 32]).unwrap();
    assert!(s.state.claim_setup_detection([3; 32]).is_none(), "the cap");
    let r = c.post(DETECT, &json!({ "host": "192.0.2.1" })).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
    assert!(r.json()["message"]
        .as_str()
        .unwrap()
        .contains("already running"));
    drop(first);
    let r = c.post(DETECT, &json!({ "host": "192.0.2.1" })).await;
    assert_eq!(r.status, StatusCode::OK);
    drop(second);
    // The request's own claim ended with it.
    assert!(s.state.claim_setup_detection([4; 32]).is_some());
}

/// A server whose detections ask fakes on `127.0.0.1`: IMAP at `imap`, SMTP
/// at `smtp`, ManageSieve closed, DAV at `dav`.
fn detect_server(roots: &[Vec<u8>], imap: u16, smtp: u16, dav: u16) -> TestServer {
    let hooks = TestHooks::trust_roots(roots)
        .unwrap()
        .with_sieve_port(held_closed_port())
        .with_dav_port(dav)
        .with_detect_ports(imap, smtp);
    TestServer::builder()
        .mail(MailOptions {
            test_hooks: hooks,
            ..MailOptions::default()
        })
        .build()
}

#[tokio::test]
async fn reports_what_was_found_and_what_was_not() {
    let imap = FakeImap::start().await;
    let contacts = FakeContacts::start("ada@example.com", "Mailbox-Secret-Ada-4q8Lr2").await;
    let s = detect_server(
        &[
            imap.certificate_der().to_vec(),
            contacts.certificate_der().to_vec(),
        ],
        imap.port(),
        held_closed_port(),
        contacts.port(),
    );
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c.post(DETECT, &json!({ "host": "127.0.0.1." })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["host"], "127.0.0.1");
    assert_eq!(body["outcome"], "checked");
    assert_eq!(
        services(&body),
        ["found", "not_reachable", "not_reachable", "found"].map(str::to_owned)
    );
    // Reported at the Mailcow ports that are saved, not the test listeners.
    assert_eq!(body["imap"]["port"], 993);
    assert_eq!(body["dav"]["port"], 443);
    for port in [imap.port(), contacts.port()] {
        assert!(!r.body.contains(&port.to_string()), "{}", r.body);
    }
}

#[tokio::test]
async fn nothing_listening_finds_nothing_and_setup_still_completes() {
    let other = FakeContacts::start("x@example.com", "unused-password").await;
    let s = detect_server(
        &[other.certificate_der().to_vec()],
        held_closed_port(),
        held_closed_port(),
        held_closed_port(),
    );
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c.post(DETECT, &json!({ "host": "127.0.0.1" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["outcome"], "checked");
    assert_eq!(services(&body), ["not_reachable"; 4].map(str::to_owned));
    // What was typed is still saved.
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn an_untrusted_certificate_is_a_certificate_problem() {
    // The fake's certificate is not trusted (another one is).
    let imap = FakeImap::start().await;
    let other = FakeContacts::start("x@example.com", "unused-password").await;
    let s = detect_server(
        &[other.certificate_der().to_vec()],
        imap.port(),
        held_closed_port(),
        held_closed_port(),
    );
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c.post(DETECT, &json!({ "host": "127.0.0.1" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["imap"]["result"], "certificate_problem");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_goes_away_stops_the_detection_which_is_still_recorded() {
    // IMAP, SMTP and DAV accept and never answer: the detection would wait
    // for its whole limit.
    let silent = silent_port().await;
    let other = FakeContacts::start("x@example.com", "unused-password").await;
    let s = detect_server(&[other.certificate_der().to_vec()], silent, silent, silent);
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    // The client gives up (and its request with it) after half a second.
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        c.post(DETECT, &json!({ "host": "127.0.0.1" })),
    )
    .await;
    assert!(gave_up.is_err(), "the silent servers never answer");

    // The detection stops at once: its claim is released, so the session can
    // detect again and the server-wide cap is free.
    let freed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let (Some(a), Some(b)) = (
                s.state.claim_setup_detection([9; 32]),
                s.state.claim_setup_detection([10; 32]),
            ) {
                drop((a, b));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(freed.is_ok(), "the claim of the stopped detection was kept");
    assert_eq!(detect(&mut c).await.status, StatusCode::OK);

    // Both are in the audit log (the claim ends only after the row is
    // written): the stopped one as cancelled.
    let rows = detection_rows(&mut c).await;
    let outcomes: Vec<&str> = rows
        .iter()
        .map(|e| e["details"]["outcome"].as_str().unwrap())
        .collect();
    assert!(outcomes.contains(&"cancelled"), "{outcomes:?}");
    assert!(outcomes.contains(&"address_not_allowed"), "{outcomes:?}");
    let cancelled = rows
        .iter()
        .find(|e| e["details"]["outcome"] == "cancelled")
        .unwrap();
    assert_eq!(cancelled["details"]["host"], "127.0.0.1");
    assert_eq!(cancelled["clientIp"], "203.0.113.10");
}

#[tokio::test]
async fn new_outcomes_and_findings_are_in_the_wire_shape() {
    // Plain text on the IMAP port: `not_encrypted`, never a certificate
    // problem.
    let plain = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain_port = plain.local_addr().unwrap().port();
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        while let Ok((mut tcp, _)) = plain.accept().await {
            tokio::spawn(async move {
                let _ = tcp
                    .write_all(b"* OK [CAPABILITY IMAP4rev1] plain\r\n")
                    .await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            });
        }
    });
    let other = FakeContacts::start("x@example.com", "unused-password").await;
    let s = detect_server(
        &[other.certificate_der().to_vec()],
        plain_port,
        held_closed_port(),
        held_closed_port(),
    );
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c
        .post(
            DETECT,
            &json!({ "host": "127.0.0.1", "privateNetwork": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["imap"]["result"], "not_encrypted");
    // A name for loopback without the private-network statement: the
    // address rule of the test listeners lets loopback through, the connect
    // policy refuses it (only a typed IP address or a stated private network
    // allows it there): its own outcome.
    let r = c.post(DETECT, &json!({ "host": "localhost" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "not_allowed_by_policy");
}
