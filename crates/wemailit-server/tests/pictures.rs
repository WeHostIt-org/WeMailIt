//! Pictures in mail, the reading half: the list of the pictures sent inside a
//! message, one picture's bytes, Save All (a ZIP), the frame document with
//! large pictures or (in Junk) with the pictures sent inside, and Always Load
//! From This Sender — against the engine's fake IMAP server (whose host,
//! `127.0.0.1`, is the person's own receiving server).
//!
//! How pictures are found, sniffed and limited, ZIPs built and senders
//! verified is tested in `wemailit-core` (`pictures_tests.rs`); every route's
//! answer to another person's ids is also checked by the route-table sweep in
//! `mail.rs`.

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::json;
use wemailit_core::testing::{FakeImap, FakeSmtpOptions};
use wemailit_server::mail::MailOptions;

/// The accounts count as made for the administrator's Mailcow server (the
/// fake cannot listen on Mailcow's own ports, so the Mail Server is "other").
fn as_mailcow(mut o: MailOptions) -> MailOptions {
    o.test_hooks = o.test_hooks.with_mailcow_accounts();
    o
}

/// The fake mail server with Ada and Bea, their accounts counting as Mailcow
/// accounts.
async fn start() -> (FakeImap, TestServer) {
    mailfake::start_with_mail(as_mailcow).await
}

/// A 1×1 PNG.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";

/// What a browser sends when the app's frame loads the document.
const FRAME_LOAD: &[(&str, &str)] = &[
    ("sec-fetch-dest", "iframe"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "navigate"),
];

/// The person's own server (the account's mail host) verified the sender.
const OWN: &str =
    "127.0.0.1; dkim=pass header.d=harbor.example; dmarc=pass header.from=harbor.example";

/// A newsletter sent inside with: a PNG named `../../CON.gif`; a PNG declared
/// as a GIF and named `invoice.exe` (its bytes are not what it claims, so it
/// is no picture); and an SVG with a script (no picture either). `results` is
/// its topmost `Authentication-Results` header.
fn newsletter(results: &str, tag: &str) -> Vec<u8> {
    let png = base64::engine::general_purpose::STANDARD.encode(PNG);
    format!(
        "Authentication-Results: {results}\r\n\
From: Harbor Photo Club <news@harbor.example>\r\n\
To: ada@example.com\r\n\
Subject: Club News {tag}\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <{tag}@harbor.example>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Club news</p><img src=\"cid:logo\" alt=\"Club logo\"><img src=\"cid:drawing\" alt=\"Drawing\"><img src=\"cid:fake\">\r\n\
--b1\r\n\
Content-Type: image/png\r\n\
Content-ID: <logo>\r\n\
Content-Disposition: inline; filename=\"../../CON.gif\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{png}\r\n\
--b1\r\n\
Content-Type: image/gif\r\n\
Content-ID: <fake>\r\n\
Content-Disposition: inline; filename=\"invoice.exe\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{png}\r\n\
--b1\r\n\
Content-Type: image/svg+xml\r\n\
Content-ID: <drawing>\r\n\
Content-Disposition: inline; filename=\"drawing.svg\"\r\n\
\r\n\
<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>\r\n\
--b1--\r\n"
    )
    .into_bytes()
}

/// Signs in with Mailbox Login and syncs every account.
async fn mailbox_user<'a>(s: &'a common::TestServer, email: &str, password: &str) -> Client<'a> {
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

/// The id of the message with `subject` in the folder with `role`.
async fn id_in(c: &mut Client<'_>, role: &str, subject: &str) -> String {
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
                return m["id"].as_str().unwrap().to_owned();
            }
        }
    }
    panic!("no {subject:?} in {role}")
}

fn header_of<'a>(r: &'a Res, name: &str) -> &'a str {
    r.headers
        .get(name)
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_str()
        .unwrap()
}

fn list_path(id: &str) -> String {
    format!("/api/v1/mail/messages/{id}/pictures")
}

/// A download's headers: inert, never cached, never shown in place.
fn assert_download(r: &Res, content_type: &str, filename: &str) {
    assert_eq!(header_of(r, "content-type"), content_type);
    assert_eq!(header_of(r, "x-content-type-options"), "nosniff");
    assert_eq!(header_of(r, "cache-control"), "no-store");
    let disposition = header_of(r, "content-disposition");
    assert!(disposition.starts_with("attachment;"), "{disposition}");
    assert!(
        disposition.contains(&format!("filename=\"{filename}\"")),
        "{disposition}"
    );
    let csp = header_of(r, "content-security-policy");
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert!(csp.contains("sandbox"), "{csp}");
    assert_eq!(r.set_cookies().len(), 0);
}

#[tokio::test]
async fn the_pictures_sent_inside_are_listed_typed_by_their_bytes_and_downloaded_safely() {
    let (fake, s) = start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "list"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News list").await;

    let list = ada.get(&list_path(&id)).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert_eq!(header_of(&list, "cache-control"), "no-store");
    let list = list.json();
    let pictures = list["pictures"].as_array().unwrap();
    // Only the PNG: the part declared GIF holding a PNG and the SVG are no
    // pictures (they stay ordinary attachments).
    assert_eq!(pictures.len(), 1, "{list}");
    let png = &pictures[0];
    assert_eq!(png["kind"], "png", "{png}");
    assert_eq!(png["label"], "PNG");
    assert_eq!(png["state"], "shown");
    assert_eq!(
        (png["width"].clone(), png["height"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(png["description"], "Club logo");
    let png_name = png["filename"].as_str().unwrap();
    assert!(
        !png_name.contains('/') && !png_name.contains('\\') && !png_name.starts_with('.'),
        "{png_name}"
    );
    assert!(!png_name.eq_ignore_ascii_case("CON.png"), "{png_name}");
    // The extension follows the bytes, never the sender's name.
    assert_eq!(
        std::path::Path::new(png_name)
            .extension()
            .and_then(|e| e.to_str()),
        Some("png"),
        "{png_name}"
    );
    assert_eq!(list["inJunk"], false);
    assert_eq!(
        list["sender"],
        json!({ "address": "news@harbor.example", "verified": true,
                "canAlwaysLoad": true, "alwaysLoad": false, "trustedId": null })
    );

    // The PNG comes as image/png (not the declared GIF), as a download.
    let index = png["index"].as_u64().unwrap();
    let r = ada
        .get(&format!("/api/v1/mail/messages/{id}/pictures/{index}"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_download(&r, "image/png", png_name);
    assert_eq!(header_of(&r, "content-length"), PNG.len().to_string());
    assert!(
        r.body.ends_with("IEND\u{FFFD}B`\u{FFFD}"),
        "the bytes as they came"
    );

    // A part that is no picture (the false GIF, the SVG), one that is not in
    // the list, or not an index, is not found here.
    for bad in ["1", "2", "7", "-1", "01", "1.0", "a", "4294967296"] {
        let r = ada
            .get(&format!("/api/v1/mail/messages/{id}/pictures/{bad}"))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{bad}: {}", r.body);
    }
    // HEAD is refused.
    let head = ada
        .send(
            Method::HEAD,
            &format!("/api/v1/mail/messages/{id}/pictures/0"),
            None,
            &[],
        )
        .await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);

    // Save All: one stored ZIP with the picture only, named safely.
    let zip = ada
        .get(&format!("/api/v1/mail/messages/{id}/picture-archive"))
        .await;
    assert_eq!(zip.status, StatusCode::OK, "{}", zip.body);
    assert_download(&zip, "application/zip", "pictures.zip");
    assert!(zip.body.starts_with("PK\u{3}\u{4}"), "a ZIP");
    assert!(zip.body.contains(png_name), "{png_name}");
    assert!(!zip.body.contains("drawing.svg"));
    assert!(!zip.body.contains("invoice"));
    assert!(!zip.body.contains("../"), "no path in an entry name");

    // Nothing of this marked the message as read or changed it.
    let body = ada
        .get(&format!("/api/v1/mail/messages/{id}/body"))
        .await
        .json();
    assert_eq!(body["html"]["status"], "ready", "{body}");
}

#[tokio::test]
async fn another_persons_pictures_and_senders_are_not_found() {
    let (fake, s) = start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "owner"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let ada_id = id_in(&mut ada, "inbox", "Club News owner").await;
    let bea_id = id_in(&mut bea, "inbox", "Club News owner").await;
    assert_ne!(ada_id, bea_id);

    // Bea trusts the sender of her own copy.
    let r = bea
        .post(
            &format!("/api/v1/mail/messages/{bea_id}/trusted-sender"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let bea_sender = r.json()["id"].as_str().unwrap().to_owned();

    // Ada naming Bea's message or sender gets exactly what a missing one gets.
    let missing = ada.get(&list_path("987654321")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    for (method, path) in [
        (Method::GET, list_path(&bea_id)),
        (
            Method::GET,
            format!("/api/v1/mail/messages/{bea_id}/pictures/0"),
        ),
        (
            Method::GET,
            format!("/api/v1/mail/messages/{bea_id}/picture-archive"),
        ),
        (
            Method::POST,
            format!("/api/v1/mail/messages/{bea_id}/trusted-sender"),
        ),
        (
            Method::DELETE,
            format!("/api/v1/mail/trusted-senders/{bea_sender}"),
        ),
    ] {
        let r = ada.send(method.clone(), &path, None, &[]).await;
        assert_eq!(
            r.status,
            StatusCode::NOT_FOUND,
            "{method} {path}: {}",
            r.body
        );
        assert_eq!(r.body, missing.body, "{method} {path}");
    }
    // Bea's sender is still hers; Ada trusts nobody.
    let bea_list = bea.get("/api/v1/mail/trusted-senders").await.json();
    assert_eq!(
        bea_list["senders"].as_array().unwrap().len(),
        1,
        "{bea_list}"
    );
    let ada_list = ada.get("/api/v1/mail/trusted-senders").await.json();
    assert_eq!(ada_list, json!({ "senders": [] }));
    // Bea's trust is hers only: Ada's copy of the same message is not trusted.
    let ada_view = ada.get(&list_path(&ada_id)).await.json();
    assert_eq!(ada_view["sender"]["alwaysLoad"], false, "{ada_view}");
    assert_eq!(ada_view["sender"]["canAlwaysLoad"], true, "{ada_view}");
}

#[tokio::test]
async fn a_trusted_sender_is_listed_shown_and_removed() {
    let (fake, s) = start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "trust"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News trust").await;

    // The request names the message only; a body naming an address is not read.
    let r = ada
        .post(
            &format!("/api/v1/mail/messages/{id}/trusted-sender"),
            &json!({ "address": "someone@else.example" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sender = r.json();
    assert_eq!(sender["address"], "news@harbor.example", "{sender}");
    let sender_id = sender["id"].as_str().unwrap().to_owned();
    // Twice is once.
    let again = ada
        .post(
            &format!("/api/v1/mail/messages/{id}/trusted-sender"),
            &json!({}),
        )
        .await;
    assert_eq!(again.json()["id"], sender_id.as_str());

    let list = ada.get("/api/v1/mail/trusted-senders").await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert_eq!(list.json()["senders"], json!([sender]));
    let view = ada.get(&list_path(&id)).await.json();
    assert_eq!(
        view["sender"],
        json!({ "address": "news@harbor.example", "verified": true,
                "canAlwaysLoad": false, "alwaysLoad": true, "trustedId": sender_id })
    );

    let r = ada
        .send(
            Method::DELETE,
            &format!("/api/v1/mail/trusted-senders/{sender_id}"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        ada.get("/api/v1/mail/trusted-senders").await.json(),
        json!({ "senders": [] })
    );
    let view = ada.get(&list_path(&id)).await.json();
    assert_eq!(view["sender"]["alwaysLoad"], false);
    // The message itself is still there.
    let body = ada.get(&format!("/api/v1/mail/messages/{id}/body")).await;
    assert_eq!(body.status, StatusCode::OK);
    // Removing it again: not found.
    let r = ada
        .send(
            Method::DELETE,
            &format!("/api/v1/mail/trusted-senders/{sender_id}"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_forged_or_unconfirmed_sender_cannot_be_trusted() {
    let (fake, s) = start().await;
    for (results, tag) in [
        // Another server's verdict, however good it looks.
        (
            "mx.attacker.example; dmarc=pass header.from=harbor.example",
            "other-server",
        ),
        // The own server's name only inside a comment.
        (
            "(127.0.0.1) mx.attacker.example; dmarc=pass header.from=harbor.example",
            "comment",
        ),
        // The own server, but the pass is for another domain (look-alike).
        (
            "127.0.0.1; dmarc=pass header.from=harb0r.example",
            "look-alike",
        ),
        // The own server says DMARC failed.
        (
            "127.0.0.1; dkim=pass header.d=harbor.example; dmarc=fail header.from=harbor.example",
            "failed",
        ),
        // A DKIM signature alone is not enough.
        ("127.0.0.1; dkim=pass header.d=harbor.example", "dkim-only"),
        // A second DMARC pass written into the header through an envelope
        // address the server copied into a comment unescaped.
        (
            "127.0.0.1; dmarc=none header.from=harbor.example; spf=pass (domain of \"x); \
             dmarc=pass header.from=harbor.example; spf=pass (\"@evil.example designates \
             192.0.2.1) smtp.mailfrom=evil.example",
            "injected",
        ),
    ] {
        fake.add_raw_message("INBOX", &newsletter(results, tag));
    }
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    for tag in [
        "other-server",
        "comment",
        "look-alike",
        "failed",
        "dkim-only",
        "injected",
    ] {
        let id = id_in(&mut ada, "inbox", &format!("Club News {tag}")).await;
        let view = ada.get(&list_path(&id)).await.json();
        assert_eq!(
            view["sender"],
            json!({ "address": null, "verified": false, "canAlwaysLoad": false,
                    "alwaysLoad": false, "trustedId": null }),
            "{tag}"
        );
        let r = ada
            .post(
                &format!("/api/v1/mail/messages/{id}/trusted-sender"),
                &json!({}),
            )
            .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::CONFLICT, "conflict"),
            "{tag}: {}",
            r.body
        );
        assert!(
            !r.body.contains("harbor"),
            "{tag}: no address in the answer"
        );
    }
    assert_eq!(
        ada.get("/api/v1/mail/trusted-senders").await.json(),
        json!({ "senders": [] })
    );
}

/// Always Load is offered only for an account made for a Mailcow server,
/// whose receiving server is known to add its own verdict: here the
/// administrator's Mail Server is "other", so a sender the header calls
/// verified is still not offered, and the route refuses.
#[tokio::test]
async fn a_sender_on_an_account_that_is_not_mailcow_cannot_be_trusted() {
    let (fake, s) = mailfake::start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "other-kind"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News other-kind").await;
    let view = ada.get(&list_path(&id)).await.json();
    assert_eq!(
        view["sender"],
        json!({ "address": null, "verified": false, "canAlwaysLoad": false,
                "alwaysLoad": false, "trustedId": null }),
        "{view}"
    );
    let r = ada
        .post(
            &format!("/api/v1/mail/messages/{id}/trusted-sender"),
            &json!({}),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    assert_eq!(
        ada.get("/api/v1/mail/trusted-senders").await.json(),
        json!({ "senders": [] })
    );
}

/// A link in a message or on another site (or a typed address) opens a
/// top-level navigation that carries the session cookie: the list, a
/// picture and the ZIP refuse it before anything is looked up, exactly like
/// an attachment. The app's own `fetch` is same-origin.
#[tokio::test]
async fn picture_downloads_answer_only_the_apps_own_page() {
    let (fake, s) = start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "site"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News site").await;
    let paths = [
        list_path(&id),
        format!("/api/v1/mail/messages/{id}/pictures/0"),
        format!("/api/v1/mail/messages/{id}/picture-archive"),
        format!("/api/v1/mail/messages/{id}/attachments/0"),
    ];
    for site in ["cross-site", "same-site", "none"] {
        for path in &paths {
            let r = ada
                .send(
                    Method::GET,
                    path,
                    None,
                    &[("sec-fetch-site", site), ("sec-fetch-mode", "navigate")],
                )
                .await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{site} {path}"
            );
            assert_eq!(r.headers.get("content-disposition"), None, "{site} {path}");
        }
    }
    for path in &paths {
        let r = ada
            .send(
                Method::GET,
                path,
                None,
                &[
                    ("sec-fetch-site", "same-origin"),
                    ("sec-fetch-mode", "cors"),
                ],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body);
    }
}

/// A picture and the ZIP are downloads: they count towards the person's
/// download limit (here 2 a minute) like an attachment, and share it.
#[tokio::test]
async fn picture_downloads_count_towards_the_download_limit() {
    let (fakes, s) = mailfake::start_with(FakeSmtpOptions::default(), as_mailcow, |b| {
        let mut policies = wemailit_server::throttle::Policies::default();
        policies.mail_download.max = 2;
        b.throttle(&policies)
    })
    .await;
    fakes
        .imap
        .add_raw_message("INBOX", &newsletter(OWN, "limit"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News limit").await;
    let picture = format!("/api/v1/mail/messages/{id}/pictures/0");
    assert_eq!(ada.get(&picture).await.status, StatusCode::OK);
    let zip = format!("/api/v1/mail/messages/{id}/picture-archive");
    assert_eq!(ada.get(&zip).await.status, StatusCode::OK);
    for path in [
        &picture,
        &zip,
        &format!("/api/v1/mail/messages/{id}/attachments/0"),
    ] {
        let r = ada.get(path).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            "{path}"
        );
    }
    // The list is no download: still answered.
    assert_eq!(ada.get(&list_path(&id)).await.status, StatusCode::OK);
}

#[tokio::test]
async fn in_junk_nothing_is_trusted_and_the_pictures_inside_wait_to_be_asked_for() {
    let (fake, s) = start().await;
    fake.add_mailbox("Junk", Some("\\Junk"));
    fake.add_raw_message("Junk", &newsletter(OWN, "junk"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "junk", "Club News junk").await;

    let view = ada.get(&list_path(&id)).await.json();
    assert_eq!(view["inJunk"], true, "{view}");
    // Verified, but never offered or applied in Junk.
    assert_eq!(view["sender"]["canAlwaysLoad"], false, "{view}");
    assert_eq!(view["sender"]["alwaysLoad"], false, "{view}");
    let r = ada
        .post(
            &format!("/api/v1/mail/messages/{id}/trusted-sender"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.json()["message"], "Images are never loaded in Junk.");

    // The frame leaves the pictures sent inside out until they are asked for.
    let frame = |query: &str| format!("/api/v1/mail/messages/{id}/html{query}");
    let plain = ada.send(Method::GET, &frame(""), None, FRAME_LOAD).await;
    assert_eq!(plain.status, StatusCode::OK, "{}", plain.body);
    assert!(!plain.body.contains("data:image/png"), "{}", plain.body);
    let inside = ada
        .send(Method::GET, &frame("?inside=true"), None, FRAME_LOAD)
        .await;
    assert_eq!(inside.status, StatusCode::OK, "{}", inside.body);
    assert_eq!(inside.body.matches("data:image/png;base64,").count(), 1);
    // Never the SVG, never a script.
    assert!(!inside.body.contains("svg"), "{}", inside.body);
    assert!(!inside.body.contains("<script"), "{}", inside.body);
    // An unknown option is refused rather than ignored.
    let odd = ada
        .send(Method::GET, &frame("?inside=yes"), None, FRAME_LOAD)
        .await;
    assert_eq!(odd.status, StatusCode::BAD_REQUEST, "{}", odd.body);
}

#[tokio::test]
async fn the_frame_shows_the_pictures_inside_outside_junk() {
    let (fake, s) = start().await;
    fake.add_raw_message("INBOX", &newsletter(OWN, "frame"));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_in(&mut ada, "inbox", "Club News frame").await;
    for query in ["", "?large=true"] {
        let r = ada
            .send(
                Method::GET,
                &format!("/api/v1/mail/messages/{id}/html{query}"),
                None,
                FRAME_LOAD,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.body);
        assert_eq!(
            r.body.matches("data:image/png;base64,").count(),
            1,
            "{query}"
        );
        let csp = header_of(&r, "content-security-policy");
        assert!(
            csp.starts_with("default-src 'none'; img-src data:;"),
            "{csp}"
        );
        assert!(!csp.contains("script-src"), "{csp}");
    }
}
