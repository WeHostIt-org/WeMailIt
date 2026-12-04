//! Look Up during first-time setup (`POST /setup/mail-server/look-up`): the
//! mail settings an email address's domain publishes, fetched by the server.
//!
//! Nothing here reaches the internet or a real mail server: the published
//! file is served by a local https site on 127.0.0.1, which the engine may
//! fetch from only through the test-only `TestHooks::allow_feed_loopback_port`,
//! and every name (the domain's and the suggested servers') is answered from
//! the test-only table `TestHooks::with_feed_names`. Suggested servers are only
//! resolved, never connected to.

mod common;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{default_setup, TestServer};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wemailit_core::TestHooks;
use wemailit_server::mail::MailOptions;
use wemailit_server::throttle::{Policies, WindowLimit};

const LOOK_UP: &str = "/api/v1/setup/mail-server/look-up";
const FIRST: &str = "/mail/config-v1.1.xml?emailaddress=priya%40example.test";
const SECOND: &str = "/.well-known/autoconfig/mail/config-v1.1.xml";

/// What a Mailcow is believed to publish (not compared with a real one).
const MAILCOW: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<clientConfig version="1.1"><emailProvider id="example.test">
<incomingServer type="imap"><hostname>mail.example.test</hostname><port>993</port><socketType>SSL</socketType><username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></incomingServer>
<incomingServer type="imap"><hostname>mail.example.test</hostname><port>143</port><socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></incomingServer>
<incomingServer type="pop3"><hostname>mail.example.test</hostname><port>995</port><socketType>SSL</socketType><username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></incomingServer>
<outgoingServer type="smtp"><hostname>mail.example.test</hostname><port>465</port><socketType>SSL</socketType><username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></outgoingServer>
<outgoingServer type="smtp"><hostname>mail.example.test</hostname><port>587</port><socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username><authentication>password-cleartext</authentication></outgoingServer>
</emailProvider></clientConfig>"#;

/// A local https site answering by path (404 otherwise), counting requests.
struct Site {
    port: u16,
    cert: Vec<u8>,
    files: Arc<Mutex<HashMap<String, String>>>,
    asked: Arc<AtomicUsize>,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn start(files: &[(&str, &str)]) -> Self {
        let certified = rcgen::generate_simple_self_signed(vec![
            "autoconfig.example.test".to_owned(),
            "example.test".to_owned(),
        ])
        .unwrap();
        let cert = certified.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()),
        );
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let files = Arc::new(Mutex::new(
            files
                .iter()
                .map(|(p, b)| ((*p).to_owned(), (*b).to_owned()))
                .collect::<HashMap<_, _>>(),
        ));
        let asked = Arc::new(AtomicUsize::new(0));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let (served, counted, seen) = (Arc::clone(&files), Arc::clone(&asked), Arc::clone(&heads));
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let served = Arc::clone(&served);
                let counted = Arc::clone(&counted);
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    seen.lock().unwrap().push(head);
                    let body = served.lock().unwrap().get(&path).cloned();
                    let out = match body {
                        Some(body) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                    };
                    let _ = tls.write_all(out.as_bytes()).await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Self {
            port,
            cert: cert.to_vec(),
            files,
            asked,
            heads,
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }

    fn serve(&self, path: &str, body: &str) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), body.to_owned());
    }
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A server whose engine may fetch from `site`, with `names` for every name.
fn server(site: &Site, names: &[(&str, &str)], policies: Option<&Policies>) -> TestServer {
    let names: Vec<(&str, IpAddr)> = names.iter().map(|(n, a)| (*n, ip(a))).collect();
    let hooks = TestHooks::trust_roots(std::slice::from_ref(&site.cert))
        .unwrap()
        .allow_feed_loopback_port(site.port)
        .with_feed_names(&names);
    let mut b = TestServer::builder().mail(MailOptions {
        test_hooks: hooks,
        ..MailOptions::default()
    });
    if let Some(p) = policies {
        b = b.throttle(p);
    }
    b.build()
}

const GOOD_NAMES: &[(&str, &str)] = &[
    ("autoconfig.example.test", "127.0.0.1"),
    ("example.test", "127.0.0.1"),
    // Only resolved for the host check, never connected to.
    ("mail.example.test", "93.184.216.34"),
];

/// The setup audit rows of Look Up, read as the administrator after setup.
async fn lookup_rows(c: &mut common::Client<'_>) -> Vec<Value> {
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = c.get("/api/v1/admin/audit-log").await;
    r.json()["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "setup.mail_settings_looked_up")
        .cloned()
        .collect()
}

#[tokio::test]
async fn published_settings_are_suggested_with_where_they_came_from() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let s = server(&site, GOOD_NAMES, None);
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c
        .post(LOOK_UP, &json!({ "email": " priya@Example.TEST " }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["domain"], "example.test");
    let found = &body["found"];
    assert_eq!(found["source"], "autoconfig_host");
    assert_eq!(
        found["sourceAddress"],
        format!(
            "https://autoconfig.example.test:{}/mail/config-v1.1.xml",
            site.port
        ),
        "the address that answered, without the email address"
    );
    assert_eq!(
        found["imap"],
        json!({ "host": "mail.example.test", "port": 993, "security": "tls",
                "place": "in_domain", "addresses": "public", "username": null })
    );
    // TLS preferred (D7): 465 over 587.
    assert_eq!(found["smtp"]["port"], 465);
    assert_eq!(found["smtp"]["security"], "tls");
    assert_eq!(found["refused"], 0);
    assert_eq!(body["tried"], json!([]));
    // Only source 1 was asked, with the address and nothing else.
    let heads = site.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    for absent in ["cookie", "authorization", "referer", "wemailit_setup"] {
        assert!(!head.contains(absent), "{absent}");
    }

    // The audit row has the domain and the outcome, never the address.
    let rows = lookup_rows(&mut c).await;
    assert_eq!(rows.len(), 1);
    let details = &rows[0]["details"];
    assert_eq!(details["domain"], "example.test");
    assert_eq!(details["outcome"], "found");
    assert_eq!(details["source"], "autoconfig_host");
    let text = rows[0].to_string().to_ascii_lowercase();
    assert!(!text.contains("priya"), "{text}");
}

#[tokio::test]
async fn a_suggested_server_on_a_private_address_is_dropped() {
    let site = Site::start(&[(FIRST, MAILCOW), (SECOND, MAILCOW)]).await;
    let s = server(
        &site,
        &[
            ("autoconfig.example.test", "127.0.0.1"),
            ("example.test", "127.0.0.1"),
            ("mail.example.test", "10.0.0.5"),
        ],
        None,
    );
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body = r.json();
    assert_eq!(body["found"], Value::Null);
    assert_eq!(
        body["tried"],
        json!([{ "source": "autoconfig_host", "problem": "server_not_public" }])
    );
    assert_eq!(site.asked(), 1, "the web site does not overrule it");
    // No private-network statement can be sent with a lookup.
    let r = c
        .post(
            LOOK_UP,
            &json!({ "email": "priya@example.test", "privateNetwork": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn a_domain_on_private_addresses_is_never_fetched_from() {
    let site = Site::start(&[(FIRST, MAILCOW), (SECOND, MAILCOW)]).await;
    for (auto, web) in [
        ("10.0.0.5", "192.168.1.20"),
        ("169.254.169.254", "100.64.0.1"),
        // One refused address next to the good one refuses the name.
        ("127.0.0.1", "127.0.0.1"),
    ] {
        let names: Vec<(&str, &str)> = if auto == "127.0.0.1" {
            vec![
                ("autoconfig.example.test", "127.0.0.1"),
                ("autoconfig.example.test", "10.0.0.5"),
                ("example.test", "172.16.0.9"),
                ("example.test", "127.0.0.1"),
            ]
        } else {
            vec![("autoconfig.example.test", auto), ("example.test", web)]
        };
        let s = server(&site, &names, None);
        let mut c = s.client();
        c.start_setup(&s.code()).await;
        let before = site.asked();
        let r = c
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let body = r.json();
        assert_eq!(body["found"], Value::Null, "{auto}");
        assert_eq!(
            body["tried"],
            json!([
                { "source": "autoconfig_host", "problem": "unreachable" },
                { "source": "well_known", "problem": "unreachable" },
            ]),
            "{auto}"
        );
        assert_eq!(site.asked(), before, "{auto}: nothing was fetched");
    }
}

#[tokio::test]
async fn only_a_setup_session_may_look_up() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let s = server(&site, GOOD_NAMES, None);
    // No setup session (also with a bearer token, as a desktop app sends).
    let mut c = s.client();
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "setup_session_required");
    let r = c
        .send(
            Method::POST,
            LOOK_UP,
            Some(&json!({ "email": "priya@example.test" })),
            &[("authorization", "Bearer wmd_0123456789abcdef")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "setup_session_required");
    // Without the CSRF token.
    c.start_setup(&s.code()).await;
    let token = c.csrf.take();
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.code(), "csrf_rejected");
    c.csrf = token;
    // After setup, not even the administrator.
    let r = c.post("/api/v1/setup/complete", &default_setup()).await;
    assert_eq!(r.status, StatusCode::OK);
    c.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "setup_completed");
    assert_eq!(site.asked(), 0);
}

#[tokio::test]
async fn an_address_that_cannot_be_looked_up_is_refused_before_anything() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let s = server(&site, GOOD_NAMES, None);
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for bad in [
        "",
        "priya",
        "priya@localhost",
        "priya@10.0.0.5",
        "priya@[127.0.0.1]",
        "priya@intranet",
        "pri%ya@example.test",
        "zoë@example.test",
        "priya@example.test/x",
    ] {
        let r = c.post(LOOK_UP, &json!({ "email": bad })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
        assert_eq!(r.field_errors(), ["email"], "{bad:?}");
    }
    assert_eq!(site.asked(), 0);
    assert!(lookup_rows(&mut c).await.is_empty(), "nothing recorded");
}

#[tokio::test]
async fn lookups_are_limited_per_setup_session_per_address_and_one_at_a_time() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let two = WindowLimit {
        max: 2,
        window: 900,
    };
    let roomy = WindowLimit {
        max: 100,
        window: 900,
    };
    let policies = Policies {
        setup_lookup_session: two,
        setup_lookup_ip: roomy,
        setup_lookup_global: roomy,
        ..Policies::default()
    };
    let s = server(&site, GOOD_NAMES, Some(&policies));
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for _ in 0..2 {
        let r = c
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(site.asked(), 2, "nothing fetched when limited");

    // Per client address: two setup sessions from one address.
    let policies = Policies {
        setup_lookup_session: roomy,
        setup_lookup_ip: two,
        setup_lookup_global: roomy,
        ..Policies::default()
    };
    let s = server(&site, GOOD_NAMES, Some(&policies));
    let before = site.asked();
    let mut first = s.client();
    first.start_setup(&s.code()).await;
    let mut second = s.client();
    second.start_setup(&s.code()).await;
    assert_eq!(
        first
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        second
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await
            .status,
        StatusCode::OK
    );
    let r = second
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(site.asked(), before + 2);
    // Another address still may.
    second.ip = "198.51.100.7:40000".parse().unwrap();
    assert_eq!(
        second
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await
            .status,
        StatusCode::OK
    );

    // One at a time per setup session (shared with Detect Settings): while
    // the server-wide cap of running ones is taken, a lookup is busy.
    let s = server(&site, GOOD_NAMES, None);
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let held = (
        s.state.claim_setup_detection([1; 32]).unwrap(),
        s.state.claim_setup_detection([2; 32]).unwrap(),
    );
    let before = site.asked();
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(site.asked(), before);
    drop(held);
    assert_eq!(
        c.post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_engine_limit_of_the_setup_session_holds_too() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let roomy = WindowLimit {
        max: 100,
        window: 900,
    };
    let policies = Policies {
        setup_lookup_session: roomy,
        setup_lookup_ip: roomy,
        setup_lookup_global: roomy,
        ..Policies::default()
    };
    let s = server(&site, GOOD_NAMES, Some(&policies));
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    for _ in 0..10 {
        let r = c
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(site.asked(), 10);
}

#[tokio::test]
async fn lookups_are_limited_server_wide_across_sessions_and_addresses() {
    let site = Site::start(&[(FIRST, MAILCOW)]).await;
    let roomy = WindowLimit {
        max: 100,
        window: 900,
    };
    let policies = Policies {
        setup_lookup_session: roomy,
        setup_lookup_ip: roomy,
        setup_lookup_global: WindowLimit {
            max: 2,
            window: 900,
        },
        ..Policies::default()
    };
    let s = server(&site, GOOD_NAMES, Some(&policies));
    let mut first = s.client();
    first.start_setup(&s.code()).await;
    let mut second = s.client();
    second.start_setup(&s.code()).await;
    second.ip = "198.51.100.7:40000".parse().unwrap();
    for c in [&mut first, &mut second] {
        let r = c
            .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    // A third session from a third address is still refused.
    let mut third = s.client();
    third.start_setup(&s.code()).await;
    third.ip = "203.0.113.9:40000".parse().unwrap();
    let r = third
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(site.asked(), 2, "nothing fetched when limited");
}

#[tokio::test]
async fn the_web_site_is_asked_only_when_autoconfig_is_not_there() {
    let site = Site::start(&[(SECOND, MAILCOW)]).await;
    let s = server(&site, GOOD_NAMES, None);
    let mut c = s.client();
    c.start_setup(&s.code()).await;
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    let body = r.json();
    assert_eq!(body["found"]["source"], "well_known");
    assert_eq!(
        body["tried"],
        json!([{ "source": "autoconfig_host", "problem": "not_published" }])
    );
    let heads = site.heads();
    assert_eq!(heads.len(), 2);
    assert!(
        !heads[1].contains("priya"),
        "the address goes to source 1 only"
    );
    // A published file with only unencrypted servers stops the lookup.
    site.serve(
        FIRST,
        "<clientConfig><emailProvider>\
         <incomingServer type=\"imap\"><hostname>mail.example.test</hostname><port>143</port><socketType>plain</socketType></incomingServer>\
         <outgoingServer type=\"smtp\"><hostname>mail.example.test</hostname><port>25</port><socketType>plain</socketType></outgoingServer>\
         </emailProvider></clientConfig>",
    );
    let r = c
        .post(LOOK_UP, &json!({ "email": "priya@example.test" }))
        .await;
    let body = r.json();
    assert_eq!(body["found"], Value::Null);
    assert_eq!(
        body["tried"],
        json!([{ "source": "autoconfig_host", "problem": "no_secure_settings" }])
    );
    assert_eq!(site.asked(), 3);
}
