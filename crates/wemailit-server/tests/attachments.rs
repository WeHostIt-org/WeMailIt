//! Downloading attachments: `GET /mail/messages/{messageId}/attachments/{index}`,
//! against the engine's fake IMAP server (see `common/mailfake.rs`).
//!
//! Ownership, recovery and single sign-on sessions, and accounts whose trust was
//! withdrawn are also covered for this route by the route-table driven tests in
//! `mail.rs` and `mail_security.rs`.

mod common;

use axum::http::{header, Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer, USER_PASSWORD};
use wemailit_core::testing::FakeSmtpOptions;

/// Signs in with Mailbox Login and syncs every account; returns the client.
async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    sync_all(&mut c).await;
    c
}

async fn sync_all(c: &mut Client<'_>) {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        let id = a["id"].as_str().unwrap();
        let r = c
            .send(
                Method::POST,
                &format!("/api/v1/mail/accounts/{id}/sync"),
                None,
                &[],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}

/// The ids of every message in the person's INBOX, newest conversation first.
async fn inbox_messages(c: &mut Client<'_>) -> Vec<String> {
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
    let mut ids = Vec::new();
    for item in page["items"].as_array().unwrap() {
        let conv = c
            .get(&format!(
                "/api/v1/mail/conversations/{}",
                item["id"].as_str().unwrap()
            ))
            .await
            .json();
        for m in conv["messages"].as_array().unwrap() {
            ids.push(m["id"].as_str().unwrap().to_owned());
        }
    }
    ids
}

fn attachment_path(message: &str, index: u32) -> String {
    format!("/api/v1/mail/messages/{message}/attachments/{index}")
}

fn header_of<'a>(r: &'a Res, name: &header::HeaderName) -> &'a str {
    r.headers
        .get(name)
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_str()
        .unwrap()
}

/// Every download is an inert file: never inline, never the mail's content type,
/// never sniffed, cached or embeddable.
fn assert_safe_download(r: &Res) {
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        header_of(r, &header::CONTENT_TYPE),
        "application/octet-stream"
    );
    assert!(header_of(r, &header::CONTENT_DISPOSITION).starts_with("attachment; filename=\""));
    assert_eq!(header_of(r, &header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert_eq!(header_of(r, &header::CACHE_CONTROL), "no-store");
    let csp = header_of(r, &header::CONTENT_SECURITY_POLICY);
    assert!(csp.contains("sandbox"), "{csp}");
    assert!(csp.contains("default-src 'none'"), "{csp}");
    assert_eq!(
        r.headers
            .get("cross-origin-resource-policy")
            .unwrap()
            .to_str()
            .unwrap(),
        "same-origin"
    );
    assert_eq!(r.set_cookies().len(), 0, "no cookies on a download");
}

/// A message whose attachments a sender chose to attack the reader with: HTML,
/// SVG and JavaScript, with names that try path traversal, header injection and
/// a disguised extension.
fn hostile_message() -> Vec<u8> {
    let long = "x".repeat(400);
    format!(
        "From: Mallory <mallory@example.net>\r\n\
To: ada@example.com\r\n\
Subject: Open me\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <hostile@example.net>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Have a look.\r\n\
--b\r\n\
Content-Type: text/html; name=\"../../../index.html\"\r\n\
Content-Disposition: attachment; filename=\"../../../index.html\"\r\n\
\r\n\
<script>fetch('/api/v1/mail/accounts')</script>\r\n\
--b\r\n\
Content-Type: image/svg+xml\r\n\
Content-Disposition: attachment; filename*=UTF-8''evil%0D%0ASet-Cookie%3A%20x%3D1.svg\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
PHN2Zz48L3N2Zz4=\r\n\
--b\r\n\
Content-Type: application/javascript\r\n\
Content-Disposition: attachment; filename*=UTF-8''invoice%E2%80%AEfdp.js\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
alert(1)=3B\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"{long}.txt\"\r\n\
\r\n\
long\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment\r\n\
\r\n\
nameless\r\n\
--b--\r\n"
    )
    .into_bytes()
}

#[tokio::test]
async fn an_attachment_downloads_as_an_inert_file_without_marking_the_message_read() {
    let (fake, s) = mailfake::start().await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let message = inbox_messages(&mut ada).await[0].clone();

    // The body lists it with the index the route takes.
    let body = ada
        .get(&format!("/api/v1/mail/messages/{message}/body"))
        .await
        .json();
    assert_eq!(body["attachments"][0]["index"], 0);
    assert_eq!(body["attachments"][0]["filename"], "a.pdf");
    assert_eq!(body["attachments"][0]["contentType"], "application/pdf");
    assert_eq!(body["attachments"][0]["size"], 9);

    let r = ada.get(&attachment_path(&message, 0)).await;
    assert_safe_download(&r);
    assert_eq!(r.body, "%PDF-1.4\n");
    assert_eq!(header_of(&r, &header::CONTENT_LENGTH), "9");
    assert_eq!(
        header_of(&r, &header::CONTENT_DISPOSITION),
        "attachment; filename=\"a.pdf\"; filename*=UTF-8''a.pdf"
    );

    // Reading and downloading changed nothing on the mail server (BODY.PEEK only).
    assert!(!fake.received("STORE"));
    assert!(fake.received("FETCH"));

    // An index the message has no attachment at, or not a number: the uniform 404.
    let missing = ada.get(&attachment_path("987654321", 0)).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    for index in ["1", "99", "4294967295", "4294967296", "-1", "x", "1.0"] {
        let r = ada
            .get(&format!(
                "/api/v1/mail/messages/{message}/attachments/{index}"
            ))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{index}: {}", r.body);
        assert_eq!(r.body, missing.body, "{index}");
    }
}

#[tokio::test]
async fn hostile_names_and_types_are_neutralised() {
    let (fake, s) = mailfake::start().await;
    fake.add_raw_message("INBOX", &hostile_message());
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut hostile = None;
    for id in inbox_messages(&mut ada).await {
        let body = ada
            .get(&format!("/api/v1/mail/messages/{id}/body"))
            .await
            .json();
        if body["attachments"].as_array().unwrap().len() > 1 {
            hostile = Some((id, body));
        }
    }
    let (message, body) = hostile.expect("the hostile message is listed");
    let listed: Vec<u64> = body["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["index"].as_u64().unwrap())
        .collect();
    assert_eq!(listed, [0, 1, 2, 3, 4]);

    let expect = [
        (
            "attachment; filename=\"_.._.._index.html\"; filename*=UTF-8''_.._.._index.html",
            "<script>fetch('/api/v1/mail/accounts')</script>",
        ),
        (
            "attachment; filename=\"evil__Set-Cookie_ x=1.svg\"; \
             filename*=UTF-8''evil__Set-Cookie_%20x%3D1.svg",
            "<svg></svg>",
        ),
        (
            "attachment; filename=\"invoice_fdp.js\"; filename*=UTF-8''invoice_fdp.js",
            "alert(1);",
        ),
    ];
    for (index, (disposition, content)) in (0u32..).zip(expect) {
        let r = ada.get(&attachment_path(&message, index)).await;
        assert_safe_download(&r);
        assert_eq!(header_of(&r, &header::CONTENT_DISPOSITION), disposition);
        assert_eq!(r.body, content);
    }
    // Very long names are shortened, keeping the extension.
    let r = ada.get(&attachment_path(&message, 3)).await;
    assert_safe_download(&r);
    let disposition = header_of(&r, &header::CONTENT_DISPOSITION);
    let name = disposition.split('"').nth(1).expect("a quoted file name");
    assert_eq!(name.len(), 120);
    assert!(name.ends_with("x.txt"), "{name}");
    // No name at all: a neutral one.
    let r = ada.get(&attachment_path(&message, 4)).await;
    assert_safe_download(&r);
    assert_eq!(
        header_of(&r, &header::CONTENT_DISPOSITION),
        "attachment; filename=\"attachment\"; filename*=UTF-8''attachment"
    );
    assert_eq!(r.body, "nameless");
}

#[tokio::test]
async fn another_persons_attachment_reads_like_a_missing_one() {
    let (_fakes, s) = mailfake::start_sending().await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_message = inbox_messages(&mut bea).await[0].clone();
    // Bea's own download works (and caches her message).
    assert_safe_download(&bea.get(&attachment_path(&bea_message, 0)).await);

    let foreign = ada.get(&attachment_path(&bea_message, 0)).await;
    let missing = ada.get(&attachment_path("987654321", 0)).await;
    let no_index = ada.get(&attachment_path(&bea_message, 7)).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, missing.body);
    assert_eq!(foreign.body, no_index.body);
    assert_eq!(foreign.headers.get(header::CONTENT_DISPOSITION), None);
}

#[tokio::test]
async fn attachments_above_the_limit_are_refused() {
    let (_fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.limits.max_attachment_download_size = 8;
        o
    })
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let message = inbox_messages(&mut ada).await[0].clone();
    let r = ada.get(&attachment_path(&message, 0)).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large"),
        "{}",
        r.body
    );
    assert_eq!(r.headers.get(header::CONTENT_DISPOSITION), None);
}

/// A second client with the same session, for requests that run at once.
fn twin<'a>(c: &Client<'a>) -> Client<'a> {
    Client {
        server: c.server,
        cookies: c.cookies.clone(),
        csrf: c.csrf.clone(),
        ip: c.ip,
        origin: c.origin.clone(),
        log: Vec::new(),
    }
}

/// At most two downloads per person and the configured number server-wide run at
/// once; more are refused with `429 mail_busy` without waiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_are_limited_per_person_and_server_wide() {
    let (fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.download_concurrency = 2;
        // The second download waits for the first's mail server connection.
        o.limits.max_body_fetches_per_account = 1;
        o
    })
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let ada_message = inbox_messages(&mut ada).await[0].clone();
    let bea_message = inbox_messages(&mut bea).await[0].clone();
    let path = attachment_path(&ada_message, 0);

    let (reached, release) = fakes.imap.hold("EXAMINE");
    let mut first = twin(&ada);
    let mut second = twin(&ada);
    let held = async { tokio::join!(first.get(&path), second.get(&path)) };
    let probe = async {
        reached.notified().await;
        // Let the second download take its slot and wait for the connection.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let third = ada.get(&path).await;
        let other = bea.get(&attachment_path(&bea_message, 0)).await;
        release.notify_one();
        (third, other)
    };
    let ((a, b), (third, other)) = tokio::join!(held, probe);
    assert_eq!(
        (third.status, third.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "mail_busy"),
        "{}",
        third.body
    );
    assert_eq!(
        (other.status, other.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "mail_busy"),
        "the server-wide limit: {}",
        other.body
    );
    assert_safe_download(&a);
    assert_safe_download(&b);
    // Finished downloads free their slots.
    assert_safe_download(&ada.get(&path).await);
    assert_safe_download(&bea.get(&attachment_path(&bea_message, 0)).await);
}

/// After the administrator changes the Mail Server, the person's Mailbox Login
/// session ends; their WeMailIt-password session keeps what reading keeps (the
/// cached message), and nothing reaches the old mail server.
#[tokio::test]
async fn an_account_whose_trust_was_withdrawn_is_not_downloaded_again() {
    let (fakes, s) = mailfake::start_sending().await;
    s.add_user(ADA, USER_PASSWORD).await;
    fakes.imap.add_message_with_attachment(
        "INBOX",
        "<second@example.org>",
        "Second",
        "Another file.",
    );
    let mut mailbox = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let messages = inbox_messages(&mut mailbox).await;
    assert_eq!(messages.len(), 2);
    let mut local = s.client();
    assert_eq!(local.login(ADA, USER_PASSWORD).await.status, StatusCode::OK);
    // One message is downloaded (and cached) before the change.
    assert_safe_download(&local.get(&attachment_path(&messages[0], 0)).await);

    mailfake::point_mail_server(&s, mailfake::closed_port()).await;
    let r = mailbox.get(&attachment_path(&messages[0], 0)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);

    let connections = fakes.imap.connections();
    // Like the message text: the cached message stays readable for this session.
    assert_safe_download(&local.get(&attachment_path(&messages[0], 0)).await);
    // The other one would need the old mail server: refused, nothing contacted.
    let r = local.get(&attachment_path(&messages[1], 0)).await;
    assert!(!r.status.is_success(), "{}", r.body);
    assert_eq!(r.headers.get(header::CONTENT_DISPOSITION), None);
    assert_eq!(fakes.imap.connections(), connections);
}

/// The download request of `c` (with its cookies) as the server receives it, so
/// the test can hold the response body without reading it.
fn raw_get(c: &Client<'_>, path: &str) -> axum::http::Request<axum::body::Body> {
    let cookies: Vec<String> = c.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut req = axum::http::Request::get(path)
        .header(header::HOST, "webmail.example.com")
        .header(header::COOKIE, cookies.join("; "))
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(c.ip));
    req
}

/// A client that takes the response but never reads its body holds the
/// download slot only until the sending deadline (here 1 second plus one per 64
/// KiB); then the slot is free for others and the body ends with an error (the
/// connection is closed).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_that_does_not_take_the_body_loses_its_slot_at_the_deadline() {
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;
    let (_fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.download_concurrency = 1;
        o.download_send_time = std::time::Duration::from_secs(1);
        o
    })
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let ada_message = inbox_messages(&mut ada).await[0].clone();
    let bea_path = attachment_path(&inbox_messages(&mut bea).await[0], 0);

    let held = s
        .app
        .clone()
        .oneshot(raw_get(&ada, &attachment_path(&ada_message, 0)))
        .await
        .unwrap();
    assert_eq!(held.status(), StatusCode::OK);
    assert_eq!(
        held.headers().get(header::ACCEPT_RANGES).unwrap(),
        "none",
        "ranges are not supported"
    );
    // The only server-wide slot is held by the unread body.
    let busy = bea.get(&bea_path).await;
    assert_eq!(
        (busy.status, busy.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "mail_busy"),
        "{}",
        busy.body
    );
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    // Past the deadline the slot is free, although the body was never read.
    assert_safe_download(&bea.get(&bea_path).await);
    let mut body = held.into_body();
    let frame = body.frame().await.expect("a frame");
    assert!(frame.is_err(), "the late body ends with an error");
}

/// `HEAD` does not fetch and decode the attachment to answer headers only.
#[tokio::test]
async fn head_is_not_allowed_on_the_download_route() {
    let (_fake, s) = mailfake::start().await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let message = inbox_messages(&mut ada).await[0].clone();
    let r = ada
        .send(Method::HEAD, &attachment_path(&message, 0), None, &[])
        .await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{}", r.body);
    assert_eq!(header_of(&r, &header::ALLOW), "GET");
    assert_eq!(r.headers.get(header::CONTENT_DISPOSITION), None);
}
