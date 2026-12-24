//! Showing HTML mail: the frame document at `GET /mail/messages/{messageId}/html`
//! and the `html` status in `GET /mail/messages/{messageId}/body`, against the
//! engine's fake IMAP server (see `common/mailfake.rs`).
//!
//! The sanitiser itself is tested in `wemailit-core` (`html_tests.rs`, with the
//! shared corpus `api/html-mail-vectors.json`); here some of those vectors go
//! through the whole route. Ownership (the uniform `404` over every mail route),
//! recovery and single sign-on sessions, and accounts whose trust was withdrawn
//! are also covered for this route by the route-table driven tests in `mail.rs`
//! and `mail_security.rs`.
//!
//! Every server here sanitises in the server binary's own helper process
//! (`wemailit-server html-worker`), as the server does by default; the corpus
//! test also runs in-process. The worker's protocol and containment are tested
//! in `html_worker.rs`.

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::Value;
use wemailit_core::testing::FakeSmtpOptions;

/// What a browser sends when the app's frame loads the document.
const FRAME_LOAD: &[(&str, &str)] = &[
    ("sec-fetch-dest", "iframe"),
    ("sec-fetch-site", "same-origin"),
    ("sec-fetch-mode", "navigate"),
];

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";

/// Signs in with Mailbox Login and syncs every account.
async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for a in c.mail_accounts().await {
        let id = a["id"].as_str().unwrap();
        let path = format!("/api/v1/mail/accounts/{id}/sync");
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    c
}

/// Every INBOX message of the person as (subject, id).
async fn inbox(c: &mut Client<'_>) -> Vec<(String, String)> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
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
            out.push((
                m["subject"].as_str().unwrap_or_default().to_owned(),
                m["id"].as_str().unwrap().to_owned(),
            ));
        }
    }
    out
}

async fn id_of(c: &mut Client<'_>, subject: &str) -> String {
    inbox(c)
        .await
        .into_iter()
        .find(|(s, _)| s == subject)
        .unwrap_or_else(|| panic!("{subject} is listed"))
        .1
}

fn html_path(id: &str) -> String {
    format!("/api/v1/mail/messages/{id}/html")
}

async fn frame(c: &mut Client<'_>, id: &str) -> Res {
    c.send(Method::GET, &html_path(id), None, FRAME_LOAD).await
}

fn header_of<'a>(r: &'a Res, name: &str) -> &'a str {
    r.headers
        .get(name)
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_str()
        .unwrap()
}

/// A message with an HTML part (base64, so the bytes arrive exactly) and the
/// given extra MIME parts after it, inside multipart/related.
fn html_message(id: &str, subject: &str, html: &str, related: &str) -> Vec<u8> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let html = b64.encode(html.as_bytes());
    format!(
        "From: Sender <sender@example.net>\r\n\
To: ada@example.com\r\n\
Subject: {subject}\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <{id}>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=\"r\"\r\n\
\r\n\
--r\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{html}\r\n\
{related}\
--r--\r\n"
    )
    .into_bytes()
}

/// An inline image part with this Content-ID.
fn inline_part(content_type: &str, cid: &str, data: &[u8]) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(data);
    format!(
        "--r\r\n\
Content-Type: {content_type}\r\n\
Content-Transfer-Encoding: base64\r\n\
Content-ID: <{cid}>\r\n\
Content-Disposition: inline\r\n\
\r\n\
{data}\r\n"
    )
}

/// The frame document's headers: its own policy, framable only by the app,
/// never sniffed, cached, referred or embedded elsewhere.
fn assert_frame_headers(r: &Res) {
    assert_eq!(header_of(r, "content-type"), "text/html; charset=utf-8");
    let csp = header_of(r, "content-security-policy");
    assert!(
        csp.starts_with("default-src 'none'; img-src data:; style-src 'sha256-"),
        "{csp}"
    );
    for part in [
        "style-src-attr 'unsafe-inline'",
        "base-uri 'none'",
        "form-action 'none'",
        "frame-ancestors 'self'",
        "sandbox allow-popups allow-popups-to-escape-sandbox",
    ] {
        assert!(csp.contains(part), "{part} in {csp}");
    }
    for absent in [
        "script-src",
        "allow-scripts",
        "allow-same-origin",
        "connect-src",
        "http",
    ] {
        assert!(!csp.contains(absent), "{absent} in {csp}");
    }
    assert_eq!(header_of(r, "x-frame-options"), "SAMEORIGIN");
    assert_eq!(header_of(r, "x-content-type-options"), "nosniff");
    assert_eq!(header_of(r, "cache-control"), "no-store");
    assert_eq!(header_of(r, "referrer-policy"), "no-referrer");
    assert_eq!(header_of(r, "cross-origin-resource-policy"), "same-origin");
    assert_eq!(header_of(r, "accept-ranges"), "none");
    assert_eq!(header_of(r, "x-dns-prefetch-control"), "off");
    assert!(r.headers.get("content-range").is_none());
    assert_eq!(r.set_cookies().len(), 0, "no cookies on the frame document");
}

/// The rules every frame document keeps, whatever the mail.
fn assert_inert(doc: &str) {
    let lower = doc.to_ascii_lowercase();
    for bad in [
        "<script",
        "<iframe",
        "<object",
        "<embed",
        "<form",
        "<svg",
        "<math",
        "<link",
        "<base",
        "<meta http-equiv",
        "javascript:",
        "vbscript:",
        "data:text",
        "data:image/svg",
        "url(",
        "expression(",
        "@import",
    ] {
        assert!(!lower.contains(bad), "{bad} in {doc}");
    }
    // Exactly the document's own <style> and no event handler attributes.
    assert_eq!(lower.matches("<style").count(), 1, "{doc}");
    let mut rest = lower.as_str();
    while let Some(i) = rest.find(" on") {
        let name: String = rest[i + 3..]
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        assert!(
            name.is_empty() || !rest[i + 3 + name.len()..].starts_with('='),
            "event handler on{name} in {doc}"
        );
        rest = &rest[i + 3..];
    }
}

#[tokio::test]
async fn an_html_message_is_sanitised_into_an_isolated_frame_document() {
    let (fake, s) = mailfake::start_with_mail(mailfake::process_worker).await;
    let html = "<p onclick=\"alert(1)\">Hello <b>Ada</b></p>\
        <script>fetch('/api/v1/mail/accounts')</script>\
        <img src=\"cid:logo@example.net\" alt=\"Logo\">\
        <img src=\"https://tracker.example.net/pixel.gif\" alt=\"\">\
        <img src=\"http://tracker.example.net/2.gif\">\
        <img src=\"cid:missing@example.net\" alt=\"Gone\">\
        <img src=\"cid:vector@example.net\">\
        <a href=\"https://example.org/path?q=1\">Read More</a>\
        <a href=\"javascript:alert(1)\">Bad</a>\
        <p style=\"color:#336699;position:fixed;background:url(https://x.example/)\">Styled</p>";
    let related = inline_part("image/png", "logo@example.net", PNG)
        + &inline_part(
            "image/svg+xml",
            "vector@example.net",
            b"<svg onload=alert(1)></svg>",
        );
    fake.add_raw_message(
        "INBOX",
        &html_message("html-1@example.net", "Formatted News", html, &related),
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_of(&mut ada, "Formatted News").await;

    // The body reports the status and the counts, never the HTML.
    let body = ada.get(&format!("/api/v1/mail/messages/{id}/body")).await;
    assert_eq!(body.status, StatusCode::OK, "{}", body.body);
    let body = body.json();
    assert_eq!(body["hasHtml"], true);
    assert_eq!(body["html"]["status"], "ready");
    assert_eq!(body["html"]["remoteImagesBlocked"], 2);
    assert_eq!(
        body["html"]["imagesRemoved"], 2,
        "the missing and the SVG image"
    );
    assert!(!body.to_string().contains("<p"), "{body}");
    // The text Reply and Forward quote is plain text.
    let text = body["text"].as_str().unwrap();
    assert!(text.contains("Hello Ada"), "{text}");
    assert!(!text.contains('<'), "{text}");

    let r = frame(&mut ada, &id).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_frame_headers(&r);
    let doc = &r.body;
    assert_inert(doc);
    assert!(doc.starts_with("<!DOCTYPE html><html><head><meta charset=\"utf-8\">"));
    assert!(doc.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
    assert!(doc.contains("<p>Hello <b>Ada</b></p>"), "{doc}");
    let png = base64::engine::general_purpose::STANDARD.encode(PNG);
    assert!(
        doc.contains(&format!("src=\"data:image/png;base64,{png}\"")),
        "the inline image is embedded: {doc}"
    );
    assert!(!doc.contains("tracker.example.net"), "{doc}");
    for part in [
        "href=\"https://example.org/path?q=1\"",
        "rel=\"noopener noreferrer nofollow\"",
        "target=\"_blank\"",
        ">Read More</a>",
    ] {
        assert!(doc.contains(part), "{part} in {doc}");
    }
    assert!(
        doc.contains("<p style=\"color:#336699\">Styled</p>"),
        "{doc}"
    );

    // Showing it changed nothing on the mail server.
    assert!(!fake.received("STORE"));
}

#[tokio::test]
async fn the_dark_document_changes_colours_and_nothing_else() {
    let (fake, s) = mailfake::start_with_mail(mailfake::process_worker).await;
    fake.add_raw_message(
        "INBOX",
        &html_message(
            "html-dark@example.net",
            "Dark Page",
            "<div style=\"background-color:#ffffff;color:#000000\" onclick=\"alert(1)\">Hi\
             <script>alert(1)</script></div>",
            "",
        ),
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_of(&mut ada, "Dark Page").await;
    let light = frame(&mut ada, &id).await;
    assert!(light
        .body
        .contains("background-color:#ffffff;color:#000000"));
    for path in [html_path(&id), format!("{}/with-images", html_path(&id))] {
        let dark = ada
            .send(Method::GET, &format!("{path}?dark=true"), None, FRAME_LOAD)
            .await;
        assert_eq!(dark.status, StatusCode::OK);
        assert_frame_headers(&dark);
        assert_eq!(
            header_of(&dark, "content-security-policy"),
            header_of(&light, "content-security-policy")
        );
        assert!(
            dark.body.contains("<html class=\"wm-dark\">"),
            "{}",
            dark.body
        );
        assert!(
            dark.body
                .contains("<div style=\"background-color:#171b1f;color:#"),
            "{}",
            dark.body
        );
        assert!(!dark.body.contains("script") && !dark.body.contains("onclick"));
    }
}

#[tokio::test]
async fn only_get_from_a_same_origin_frame_is_answered() {
    let (fake, s) = mailfake::start_with_mail(mailfake::process_worker).await;
    fake.add_raw_message(
        "INBOX",
        &html_message("html-2@example.net", "Frame Rules", "<p>Hi</p>", ""),
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = id_of(&mut ada, "Frame Rules").await;

    // HEAD would sanitise only to send headers.
    let head = ada
        .send(Method::HEAD, &html_path(&id), None, FRAME_LOAD)
        .await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header_of(&head, "allow"), "GET");
    assert_eq!(head.body, "");

    // A Range request gets the whole document.
    let mut ranged = FRAME_LOAD.to_vec();
    ranged.push(("range", "bytes=0-10"));
    let r = ada.send(Method::GET, &html_path(&id), None, &ranged).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_frame_headers(&r);
    assert!(r.body.ends_with("<p>Hi</p></body></html>"), "{}", r.body);

    // A client that sends no Sec-Fetch headers (not a browser) is answered.
    let r = ada.get(&html_path(&id)).await;
    assert_eq!(r.status, StatusCode::OK);

    // Anything a browser marks as another kind of load is refused, before the
    // message is looked at.
    for (name, value) in [
        ("sec-fetch-dest", "document"),
        ("sec-fetch-dest", "image"),
        ("sec-fetch-dest", "script"),
        ("sec-fetch-dest", "empty"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
        ("sec-fetch-site", "none"),
    ] {
        let mut headers: Vec<(&str, &str)> = FRAME_LOAD
            .iter()
            .copied()
            .filter(|(k, _)| *k != name)
            .collect();
        headers.push((name, value));
        for path in [html_path(&id), html_path("987654321")] {
            let r = ada.send(Method::GET, &path, None, &headers).await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{name}: {value}"
            );
            // Not a frame document: the API's policy, no framing.
            assert_eq!(header_of(&r, "x-frame-options"), "DENY");
            assert!(header_of(&r, "content-security-policy").contains("frame-ancestors 'none'"));
        }
    }

    // Without a session: the API's 401, never a document.
    let mut anon = s.client();
    let r = anon
        .send(Method::GET, &html_path(&id), None, FRAME_LOAD)
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthenticated")
    );
}

#[tokio::test]
async fn another_persons_missing_and_malformed_messages_look_the_same() {
    let (fake, s) = mailfake::start_with_mail(mailfake::process_worker).await;
    fake.add_raw_message(
        "INBOX",
        &html_message(
            "html-3@example.net",
            "Private Formatting",
            "<p>Ada only</p>",
            "",
        ),
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ada_id = id_of(&mut ada, "Private Formatting").await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids: Vec<String> = inbox(&mut bea).await.into_iter().map(|(_, i)| i).collect();
    assert!(!bea_ids.contains(&ada_id));

    let missing = frame(&mut bea, "987654321").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_frame_headers(&missing);
    assert!(missing.body.contains("Not found."), "{}", missing.body);
    for id in [
        ada_id.as_str(),
        "0",
        "-1",
        "1.0",
        "x",
        "99999999999999999999",
        "%3Cb%3E",
    ] {
        let r = frame(&mut bea, id).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.body);
        assert_eq!(r.body, missing.body, "{id}");
        assert!(!r.body.contains("Ada only"));
    }
    // Ada sees her own.
    let r = frame(&mut ada, &ada_id).await;
    assert!(r.body.contains("<p>Ada only</p>"), "{}", r.body);
}

#[tokio::test]
async fn plain_text_messages_and_oversized_html_show_escaped_text() {
    let (fake, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |o| {
        let mut o = mailfake::process_worker(o);
        o.limits.max_html_size = 4096;
        o
    })
    .await;
    let fake = &fake.imap;
    let big = format!(
        "<p>Big <b>news</b> &lt;script&gt;</p>{}",
        "<div>padding text</div>".repeat(400)
    );
    // A text part to fall back to, then the large HTML.
    let raw = format!(
        "From: Sender <sender@example.net>\r\n\
To: ada@example.com\r\n\
Subject: Large Formatting\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <html-4@example.net>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=\"a\"\r\n\
\r\n\
--a\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Big news <script>alert(1)</script>\r\n\
--a\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
{big}\r\n\
--a--\r\n"
    );
    fake.add_raw_message("INBOX", raw.as_bytes());
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let id = id_of(&mut ada, "Large Formatting").await;
    let body = ada
        .get(&format!("/api/v1/mail/messages/{id}/body"))
        .await
        .json();
    assert_eq!(body["html"]["status"], "too_large", "{body}");
    assert_eq!(body["html"]["remoteImagesBlocked"], 0);
    let r = frame(&mut ada, &id).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_frame_headers(&r);
    assert_inert(&r.body);
    assert!(
        r.body
            .contains("too large to show safely. Showing its text."),
        "{}",
        r.body
    );
    assert!(
        r.body
            .contains("<pre class=\"wm-text\">Big news &lt;script&gt;alert(1)&lt;/script&gt;"),
        "{}",
        r.body
    );
    assert!(
        !r.body.contains("padding text"),
        "the raw HTML is never sent"
    );

    // A plain-text message: no HTML status, and the frame shows its text.
    let plain = id_of(&mut ada, "Quarterly Numbers").await;
    let body = ada
        .get(&format!("/api/v1/mail/messages/{plain}/body"))
        .await
        .json();
    assert_eq!(body["hasHtml"], false);
    assert!(body["html"].is_null());
    let r = frame(&mut ada, &plain).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("class=\"wm-notice\""), "{}", r.body);
    assert!(r.body.contains("Hello, the numbers are attached."));
}

/// Vectors from the shared corpus, through the whole route: the frame
/// document's body is exactly the sanitiser's output.
#[tokio::test]
async fn corpus_vectors_come_out_of_the_route_as_out_of_the_sanitiser() {
    corpus_through_the_route(mailfake::process_worker).await;
    corpus_through_the_route(|o| o).await;
}

async fn corpus_through_the_route(
    worker: impl FnOnce(wemailit_server::mail::MailOptions) -> wemailit_server::mail::MailOptions,
) {
    let corpus: Value =
        serde_json::from_str(include_str!("../../../api/html-mail-vectors.json")).unwrap();
    let cases: Vec<&Value> = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["html"].is_string() && c["exact"].is_string())
        .take(40)
        .collect();
    assert!(cases.len() >= 30, "enough vectors with an exact result");
    let (fake, s) = mailfake::start_with_mail(worker).await;
    for (i, case) in cases.iter().enumerate() {
        fake.add_raw_message(
            "INBOX",
            &html_message(
                &format!("vector-{i}@example.net"),
                &format!("Vector {i}"),
                case["html"].as_str().unwrap(),
                "",
            ),
        );
    }
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let listed = inbox(&mut ada).await;
    for (i, case) in cases.iter().enumerate() {
        let subject = format!("Vector {i}");
        let id = &listed
            .iter()
            .find(|(s, _)| *s == subject)
            .unwrap_or_else(|| panic!("{subject} is listed"))
            .1;
        let r = frame(&mut ada, id).await;
        assert_eq!(r.status, StatusCode::OK, "{}", case["name"]);
        let exact = case["exact"].as_str().unwrap();
        assert!(
            r.body.ends_with(&format!("<body>{exact}</body></html>")),
            "{}: {}",
            case["name"],
            r.body
        );
        assert_inert(&r.body);
    }
}

/// The UI's own pages state where frames may come from.
#[tokio::test]
async fn the_app_policy_allows_frames_only_from_itself() {
    let (_fake, s) = mailfake::start_with_mail(mailfake::process_worker).await;
    let mut c = s.client();
    let r = c.get("/").await;
    let csp = header_of(&r, "content-security-policy");
    assert!(csp.contains("frame-src 'self'"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert_eq!(header_of(&r, "x-frame-options"), "DENY");
}

/// A person may start only a few sanitisations in a burst; the text and the
/// frame of one message share one, and a message already prepared is shown
/// again without one.
#[tokio::test]
async fn displays_share_one_sanitisation_within_the_persons_budget() {
    let (fake, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |o| {
        let mut o = mailfake::process_worker(o);
        o.limits.html_render_burst = 1;
        o.limits.html_render_interval = std::time::Duration::from_secs(3600);
        o
    })
    .await;
    let fake = &fake.imap;
    for (i, subject) in ["First Letter", "Second Letter"].iter().enumerate() {
        fake.add_raw_message(
            "INBOX",
            &html_message(&format!("budget-{i}@example.net"), subject, "<p>Hi</p>", ""),
        );
    }
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let first = id_of(&mut ada, "First Letter").await;
    let second = id_of(&mut ada, "Second Letter").await;
    let body = |id: &str| format!("/api/v1/mail/messages/{id}/body");

    // The text with the status uses the one sanitisation; the frame and the
    // text again reuse its outcome.
    for _ in 0..2 {
        let r = ada.get(&body(&first)).await;
        assert_eq!(r.json()["html"]["status"], "ready", "{}", r.body);
        let r = frame(&mut ada, &first).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(
            r.body.ends_with("<body><p>Hi</p></body></html>"),
            "{}",
            r.body
        );
    }
    // Another message needs another: over the budget, its text is shown.
    let r = ada.get(&body(&second)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["html"]["status"], "busy", "{}", r.body);
    let r = frame(&mut ada, &second).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("The server is busy"), "{}", r.body);

    // Another person has their own budget, and never sees Ada's outcomes.
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = bea.get(&body(&first)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
