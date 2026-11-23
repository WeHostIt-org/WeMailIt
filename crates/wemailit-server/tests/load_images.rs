//! Load Images: `POST /mail/messages/{messageId}/images` and the frame
//! document `GET /mail/messages/{messageId}/html/with-images`, against the
//! engine's fake IMAP server and a local picture site (no test reaches the
//! internet).
//!
//! The picture site listens on 127.0.0.1; the server's engine may fetch from
//! it only through `TestHooks::allow_picture_loopback_port` (test support
//! only). How each picture is fetched (refused addresses, redirects, sizes,
//! sniffing, time limits) is tested in `wemailit-core`
//! (`remote_images_tests.rs`). Another person's message, and a Mailbox Login
//! session's other accounts, are also covered for both routes by the
//! route-table driven tests in `mail.rs` and `mail_security.rs`.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{header, Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wemailit_core::testing::{FakeImap, FakeSmtpOptions};

/// A 1×1 PNG.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";

/// What a browser sends when the app's frame loads the document.
const FRAME_LOAD: &[(&str, &str)] = &[
    ("sec-fetch-dest", "iframe"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "navigate"),
];

/// A local picture site: `/a.png` and `/b.png` are pictures, `/page.svg` is
/// SVG, anything else is `404`. Records every request head.
struct Site {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&heads);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    seen.lock().unwrap().push(head);
                    let (status, body): (&str, &[u8]) = match path.split('?').next().unwrap_or("") {
                        "/a.png" | "/b.png" => ("200 OK", PNG),
                        "/page.svg" => ("200 OK", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
                        _ => ("404 Not Found", b""),
                    };
                    let out = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\
                         Set-Cookie: tracker=1\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(out.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { port, heads }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

/// A site, fake mail servers, and a server whose engine may fetch pictures
/// from the site; `policies` changes the throttling.
async fn start(
    policies: Option<&wemailit_server::throttle::Policies>,
) -> (Site, FakeImap, TestServer) {
    let site = Site::start().await;
    let port = site.port;
    let (fakes, s) = mailfake::start_with(
        FakeSmtpOptions::default(),
        |mut o| {
            o.test_hooks = o.test_hooks.allow_picture_loopback_port(port);
            o
        },
        |b| match policies {
            Some(p) => b.throttle(p),
            None => b,
        },
    )
    .await;
    (site, fakes.imap, s)
}

fn newsletter(message_id: &str, port: u16) -> Vec<u8> {
    format!(
        "From: News <news@example.net>\r\n\
To: ada@example.com\r\n\
Subject: Picture News\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <{message_id}>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Pictures</p>\
<img src=\"http://127.0.0.1:{port}/a.png?user=ada\" alt=\"A\">\
<img src=\"http://127.0.0.1:{port}/b.png\" alt=\"B\">\
<img src=\"http://127.0.0.1:{port}/gone.png\" alt=\"Gone\">\
<img src=\"http://127.0.0.1:{port}/page.svg\" alt=\"Vector\">\r\n"
    )
    .into_bytes()
}

/// Signs in with Mailbox Login and syncs every account.
async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        let id = a["id"].as_str().unwrap();
        let path = format!("/api/v1/mail/accounts/{id}/sync");
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    c
}

/// The ids of the messages with `subject` in the folder with `role`.
async fn ids_in(c: &mut Client<'_>, role: &str, subject: &str) -> Vec<String> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let folder = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == role)
        .unwrap_or_else(|| panic!("a {role} folder"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{folder}/conversations"))
        .await
        .json();
    let mut out = Vec::new();
    for item in page["items"].as_array().unwrap() {
        let conv = c
            .get(&format!(
                "/api/v1/mail/conversations/{}",
                item["id"].as_str().unwrap()
            ))
            .await
            .json();
        for m in conv["messages"].as_array().unwrap() {
            if m["subject"] == subject && m["folderId"] == folder.as_str() {
                out.push(m["id"].as_str().unwrap().to_owned());
            }
        }
    }
    out
}

async fn load(c: &mut Client<'_>, id: &str) -> Res {
    c.send(
        Method::POST,
        &format!("/api/v1/mail/messages/{id}/images"),
        None,
        &[],
    )
    .await
}

async fn frame(c: &mut Client<'_>, id: &str, with_images: bool) -> Res {
    let path = if with_images {
        format!("/api/v1/mail/messages/{id}/html/with-images")
    } else {
        format!("/api/v1/mail/messages/{id}/html")
    };
    c.send(Method::GET, &path, None, FRAME_LOAD).await
}

fn header_of<'a>(r: &'a Res, name: &str) -> &'a str {
    r.headers
        .get(name)
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_str()
        .unwrap()
}

/// The frame document's headers: the same policy as the plain document, which
/// loads nothing (`img-src data:` only).
fn assert_frame_headers(r: &Res) {
    assert_eq!(header_of(r, "content-type"), "text/html; charset=utf-8");
    let csp = header_of(r, "content-security-policy");
    assert!(
        csp.starts_with("default-src 'none'; img-src data:; style-src 'sha256-"),
        "{csp}"
    );
    for absent in [
        "http",
        "127.0.0.1",
        "script-src",
        "connect-src",
        "allow-same-origin",
    ] {
        assert!(!csp.contains(absent), "{absent} in {csp}");
    }
    assert_eq!(header_of(r, "x-content-type-options"), "nosniff");
    assert_eq!(header_of(r, "cache-control"), "no-store");
    assert_eq!(header_of(r, "referrer-policy"), "no-referrer");
    assert_eq!(header_of(r, "x-frame-options"), "SAMEORIGIN");
    assert_eq!(r.set_cookies().len(), 0, "no cookies, also not the site's");
}

#[tokio::test]
async fn load_images_fetches_through_the_server_for_this_message_only() {
    let (site, fake, s) = start(None).await;
    fake.add_raw_message("INBOX", &newsletter("pics-1@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);

    // Blocked by default: nothing was asked of the site by showing it.
    let body = ada
        .get(&format!("/api/v1/mail/messages/{id}/body"))
        .await
        .json();
    assert_eq!(body["html"]["remoteImagesBlocked"], 4, "{body}");
    let plain = frame(&mut ada, &id, false).await;
    assert_eq!(plain.status, StatusCode::OK, "{}", plain.body);
    assert!(!plain.body.contains("data:image/png"), "{}", plain.body);
    let before = frame(&mut ada, &id, true).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.body);
    assert_eq!(before.body, plain.body, "nothing loaded yet");
    assert!(site.heads().is_empty(), "showing fetches nothing");

    // The client names the message only; the server fetches its pictures.
    let r = load(&mut ada, &id).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(header_of(&r, "cache-control"), "no-store");
    assert_eq!(header_of(&r, "x-content-type-options"), "nosniff");
    assert_eq!(
        r.json(),
        json!({ "total": 4, "loaded": 2, "failed": 2, "leftOut": 0,
                "reasons": ["not_found", "not_picture"], "asked": true })
    );
    assert!(!r.body.contains("127.0.0.1"), "no address in the answer");
    assert_eq!(r.set_cookies().len(), 0);

    // Each request to the site carried nothing about Ada or her session.
    let heads = site.heads();
    assert_eq!(heads.len(), 4, "{heads:?}");
    for head in &heads {
        let lower = head.to_ascii_lowercase();
        assert!(lower.contains("\r\nuser-agent: wemailit\r\n"), "{head}");
        for never in [
            "cookie",
            "referer",
            "authorization",
            "forwarded",
            "x-real-ip",
            "origin",
            "csrf",
            "session",
        ] {
            assert!(!lower.contains(never), "{never} in {head}");
        }
    }
    assert!(
        heads
            .iter()
            .any(|h| h.starts_with("GET /a.png?user=ada HTTP/1.1\r\n")),
        "the address is fetched as the message names it"
    );

    // The document with images embeds them; it still loads nothing.
    let with = frame(&mut ada, &id, true).await;
    assert_eq!(with.status, StatusCode::OK, "{}", with.body);
    assert_frame_headers(&with);
    assert_eq!(with.body.matches("src=\"data:image/png;base64,").count(), 2);
    assert!(!with.body.contains("127.0.0.1"), "{}", with.body);
    assert!(!with.body.contains("svg"), "{}", with.body);
    // The plain document stays blocked.
    let plain = frame(&mut ada, &id, false).await;
    assert!(!plain.body.contains("data:image/png"));

    // Try Again asks only for the pictures that failed.
    let again = load(&mut ada, &id).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.json()["loaded"], 2);
    let heads = site.heads();
    assert_eq!(heads.len(), 6, "{heads:?}");
    assert!(heads[4..]
        .iter()
        .all(|h| h.starts_with("GET /gone.png ") || h.starts_with("GET /page.svg ")));
}

#[tokio::test]
async fn the_frame_route_refuses_what_is_not_a_frame_load() {
    let (site, fake, s) = start(None).await;
    fake.add_raw_message("INBOX", &newsletter("pics-2@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    let path = format!("/api/v1/mail/messages/{id}/html/with-images");
    let top = ada
        .send(
            Method::GET,
            &path,
            None,
            &[
                ("sec-fetch-dest", "document"),
                ("sec-fetch-site", "cross-site"),
            ],
        )
        .await;
    assert_eq!(top.status, StatusCode::FORBIDDEN, "{}", top.body);
    let head = ada.send(Method::HEAD, &path, None, FRAME_LOAD).await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);
    // Load Images is a POST: a GET of it is no route.
    let get = ada.get(&format!("/api/v1/mail/messages/{id}/images")).await;
    assert_ne!(get.status, StatusCode::OK);
    assert!(site.heads().is_empty(), "the site was asked for nothing");
}

#[tokio::test]
async fn images_are_never_loaded_in_junk() {
    let (site, fake, s) = start(None).await;
    fake.add_mailbox("Junk", Some("\\Junk"));
    fake.add_raw_message("Junk", &newsletter("pics-junk@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "junk", "Picture News").await.remove(0);
    let r = load(&mut ada, &id).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    let with = frame(&mut ada, &id, true).await;
    assert_eq!(with.status, StatusCode::OK, "{}", with.body);
    assert!(!with.body.contains("data:image/png"));
    assert!(site.heads().is_empty(), "nothing was asked of the site");
}

#[tokio::test]
async fn another_persons_message_cannot_be_loaded_or_shown() {
    let (site, fake, s) = start(None).await;
    fake.add_raw_message("INBOX", &newsletter("pics-3@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    assert_eq!(load(&mut ada, &id).await.status, StatusCode::OK);
    let fetched = site.heads().len();

    // Bea (her own mailbox at the same fake) names Ada's message.
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let theirs = load(&mut bea, &id).await;
    let missing = load(&mut bea, "987654321").await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND, "{}", theirs.body);
    assert_eq!(theirs.body, missing.body);
    let doc = frame(&mut bea, &id, true).await;
    let absent = frame(&mut bea, "987654321", true).await;
    assert_eq!(doc.status, StatusCode::NOT_FOUND, "{}", doc.body);
    assert_eq!(doc.body, absent.body);
    assert!(!doc.body.contains("data:image/png"));
    assert_eq!(site.heads().len(), fetched, "nothing fetched for Bea");
    // Malformed ids look the same.
    for bad in ["0", "-1", "abc", "1e3"] {
        let r = load(&mut bea, bad).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{bad}");
    }
}

#[tokio::test]
async fn loads_are_rate_limited_per_person() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_images.max = 2;
    let (site, fake, s) = start(Some(&policies)).await;
    fake.add_raw_message("INBOX", &newsletter("pics-4@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    assert_eq!(load(&mut ada, &id).await.status, StatusCode::OK);
    // Probing ids counts too.
    assert_eq!(
        load(&mut ada, "987654321").await.status,
        StatusCode::NOT_FOUND
    );
    let fetched = site.heads().len();
    let r = load(&mut ada, &id).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    assert!(r.headers.get(header::RETRY_AFTER).is_some());
    assert_eq!(site.heads().len(), fetched, "nothing fetched when limited");
    // Someone else has their own budget.
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = load(&mut bea, "987654321").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

#[tokio::test]
async fn a_load_needs_the_csrf_token() {
    let (site, fake, s) = start(None).await;
    fake.add_raw_message("INBOX", &newsletter("pics-5@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    let token = ada.csrf.take();
    let r = load(&mut ada, &id).await;
    ada.csrf = token;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "csrf_rejected"),
        "{}",
        r.body
    );
    assert!(site.heads().is_empty(), "the site was asked for nothing");
}

/// `WEMAILIT_IMAGES_DENY` (here the picture site's own address): refused like
/// a private address, before any request.
#[tokio::test]
async fn the_operators_deny_list_refuses_its_addresses() {
    let site = Site::start().await;
    let port = site.port;
    let (fakes, s) = mailfake::start_with(
        FakeSmtpOptions::default(),
        |mut o| {
            o.test_hooks = o.test_hooks.allow_picture_loopback_port(port);
            o.picture_deny = wemailit_core::PictureDenyList::parse("127.0.0.1").unwrap();
            o
        },
        |b| b,
    )
    .await;
    fakes
        .imap
        .add_raw_message("INBOX", &newsletter("pics-deny@example.net", port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    let r = load(&mut ada, &id).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["loaded"], 0, "{}", r.body);
    assert_eq!(r.json()["reasons"], json!(["unreachable"]), "{}", r.body);
    assert!(site.heads().is_empty(), "nothing was asked of the site");
}

/// Signing out drops the pictures kept for the person: another session of
/// theirs shows the message blocked again.
#[tokio::test]
async fn signing_out_drops_the_loaded_pictures() {
    let (site, fake, s) = start(None).await;
    fake.add_raw_message("INBOX", &newsletter("pics-out@example.net", site.port));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = ids_in(&mut ada, "inbox", "Picture News").await.remove(0);
    let mut other = s.client();
    let r = other.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = load(&mut ada, &id).await;
    assert_eq!(r.json()["loaded"], 2, "{}", r.body);
    let with = frame(&mut other, &id, true).await;
    assert_eq!(with.body.matches("src=\"data:image/png;base64,").count(), 2);
    let out = ada
        .send(Method::POST, "/api/v1/auth/logout", None, &[])
        .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT, "{}", out.body);
    let after = frame(&mut other, &id, true).await;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);
    assert!(!after.body.contains("data:image/png"), "{}", after.body);
}
