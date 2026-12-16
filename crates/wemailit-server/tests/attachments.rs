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
    for a in c.mail_accounts().await {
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

fn archive_path(message: &str) -> String {
    format!("/api/v1/mail/messages/{message}/attachment-archive")
}

/// Save All's ZIP is an inert download named `attachments.zip`.
fn assert_safe_archive(r: &Res) {
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(header_of(r, &header::CONTENT_TYPE), "application/zip");
    assert_eq!(
        header_of(r, &header::CONTENT_DISPOSITION),
        "attachment; filename=\"attachments.zip\"; filename*=UTF-8''attachments.zip"
    );
    assert_eq!(header_of(r, &header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert_eq!(header_of(r, &header::CACHE_CONTROL), "no-store");
    assert_eq!(header_of(r, &header::CONNECTION), "close");
    let csp = header_of(r, &header::CONTENT_SECURITY_POLICY);
    assert!(csp.contains("sandbox"), "{csp}");
    assert_eq!(r.set_cookies().len(), 0, "no cookies on a download");
}

#[tokio::test]
async fn save_all_makes_one_stored_zip_with_safe_unique_names() {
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
            hostile = Some(id);
        }
    }
    let message = hostile.expect("the hostile message is listed");
    let r = ada.get(&archive_path(&message)).await;
    assert_safe_archive(&r);
    assert_eq!(r.headers.get("x-attachments-left-out"), None);
    let entries = common::zip_entries(&r.bytes);
    let names: Vec<&str> = entries.iter().map(|(n, _, _)| n.as_str()).collect();
    assert_eq!(names.len(), 5, "{names:?}");
    // The same names as one download each gives, made unique.
    assert_eq!(names[0], "_.._.._index.html");
    assert_eq!(names[1], "evil__Set-Cookie_ x=1.svg");
    assert_eq!(names[2], "invoice_fdp.js");
    assert_eq!(names[3].chars().count(), 120);
    assert!(names[3].ends_with("x.txt"), "{}", names[3]);
    assert_eq!(names[4], "attachment");
    for (name, _, method) in &entries {
        assert_eq!(*method, 0, "stored, never compressed");
        assert!(!name.contains(['/', '\\', ':']), "{name}");
        assert!(!name.chars().any(char::is_control), "{name}");
        assert!(!name.starts_with('.'), "{name}");
    }
    // The files as they came, decoded.
    assert_eq!(
        entries[0].1,
        b"<script>fetch('/api/v1/mail/accounts')</script>"
    );
    assert_eq!(entries[1].1, b"<svg></svg>");
    assert_eq!(entries[2].1, b"alert(1);");
    assert_eq!(entries[4].1, b"nameless");
    // Nothing was changed on the mail server.
    assert!(!fake.received("STORE"));
    // HEAD is refused; a missing message is the uniform 404.
    let head = ada
        .send(Method::HEAD, &archive_path(&message), None, &[])
        .await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header_of(&head, &header::ALLOW), "GET");
    let missing = ada.get(&archive_path("987654321")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    for bad in ["-1", "x", "1.0", "01x"] {
        let r = ada.get(&archive_path(bad)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{bad}: {}", r.body);
    }
}

#[tokio::test]
async fn repeated_names_in_save_all_get_numbers() {
    let (fake, s) = mailfake::start().await;
    fake.add_raw_message(
        "INBOX",
        b"From: Sam <sam@example.org>\r\n\
To: ada@example.com\r\n\
Subject: Photos\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <photos@example.org>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
\r\n\
Two photos.\r\n\
--b\r\n\
Content-Type: image/jpeg\r\n\
Content-Disposition: attachment; filename=\"photo.jpg\"\r\n\
\r\n\
first\r\n\
--b\r\n\
Content-Type: image/jpeg\r\n\
Content-Disposition: attachment; filename=\"PHOTO.jpg\"\r\n\
\r\n\
second\r\n\
--b--\r\n",
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut found = None;
    for id in inbox_messages(&mut ada).await {
        let body = ada
            .get(&format!("/api/v1/mail/messages/{id}/body"))
            .await
            .json();
        if body["attachments"][0]["filename"] == "photo.jpg" {
            found = Some(id);
        }
    }
    let r = ada.get(&archive_path(&found.unwrap())).await;
    assert_safe_archive(&r);
    let entries = common::zip_entries(&r.bytes);
    assert_eq!(
        entries
            .iter()
            .map(|(n, d, _)| (n.as_str(), d.as_slice()))
            .collect::<Vec<_>>(),
        [
            ("photo.jpg", &b"first"[..]),
            ("PHOTO (2).jpg", &b"second"[..])
        ]
    );
}

#[tokio::test]
async fn save_all_above_the_limit_is_refused() {
    let (_fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.limits.max_attachment_download_size = 8;
        o
    })
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let message = inbox_messages(&mut ada).await[0].clone();
    let r = ada.get(&archive_path(&message)).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large"),
        "{}",
        r.body
    );
    assert_eq!(r.headers.get(header::CONTENT_DISPOSITION), None);
}

#[tokio::test]
async fn save_all_with_more_than_100_attachments_is_refused() {
    let (fake, s) = mailfake::start().await;
    let mut raw = String::from(
        "From: Sam <sam@example.org>\r\nTo: ada@example.com\r\nSubject: Many\r\n\
         Date: Mon, 03 Jun 2024 12:00:00 +0000\r\nMessage-ID: <many@example.org>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nMany.\r\n",
    );
    for i in 0..101 {
        raw.push_str(
            "--b\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=\"f",
        );
        raw.push_str(&i.to_string());
        raw.push_str(".txt\"\r\n\r\nx\r\n");
    }
    raw.push_str("--b--\r\n");
    fake.add_raw_message("INBOX", raw.as_bytes());
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut refused = 0;
    for id in inbox_messages(&mut ada).await {
        let body = ada
            .get(&format!("/api/v1/mail/messages/{id}/body"))
            .await
            .json();
        if body["attachments"].as_array().unwrap().len() == 101 {
            let r = ada.get(&archive_path(&id)).await;
            assert_eq!(
                (r.status, r.code().as_str()),
                (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large"),
                "{}",
                r.body
            );
            refused += 1;
        }
    }
    assert_eq!(refused, 1);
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
        // Waited for, not slept: with the mail store in PostgreSQL its lookup
        // before the slot takes a few round trips, which on a busy machine can
        // outlast any fixed pause (then this probe took the slot instead).
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while s.state.downloads_running() < 2 && std::time::Instant::now() < until {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            s.state.downloads_running(),
            2,
            "the second download took no slot"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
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

/// A message with one plain-text attachment of about `size` bytes.
fn large_attachment_message(size: usize) -> Vec<u8> {
    let line = format!("{}\r\n", "a".repeat(76));
    let content = line.repeat(size / line.len() + 1);
    format!(
        "From: Bea <bea@example.org>\r\n\
To: ada@example.com\r\n\
Subject: Large file\r\n\
Date: Tue, 04 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <large@example.org>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
The file.\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"large.txt\"\r\n\
Content-Transfer-Encoding: 7bit\r\n\
\r\n\
{content}\r\n\
--b--\r\n"
    )
    .into_bytes()
}

/// What a slow reader saw of a download with a cheap request pipelined behind
/// it, over a real connection.
struct SlowDownload {
    /// The response's sending deadline, from when the requests were sent.
    deadline: std::time::Duration,
    /// When the connection ended for the client (end of stream or reset).
    ended: std::time::Duration,
    received: Vec<u8>,
    /// Downloads running one second before the deadline.
    slot_before_deadline: usize,
    /// Downloads running two seconds after the deadline (the server-side
    /// connection has ended by then).
    slot_after_deadline: Option<usize>,
}

impl SlowDownload {
    fn responses(&self) -> usize {
        String::from_utf8_lossy(&self.received)
            .matches("HTTP/1.1 ")
            .count()
    }
}

/// The download path and size of `large.txt` in the inbox.
async fn large_attachment(ada: &mut Client<'_>) -> (String, u64) {
    for id in inbox_messages(ada).await {
        let body = ada
            .get(&format!("/api/v1/mail/messages/{id}/body"))
            .await
            .json();
        if body["attachments"][0]["filename"] == "large.txt" {
            let size = body["attachments"][0]["size"].as_u64().unwrap();
            return (attachment_path(&id, 0), size);
        }
    }
    panic!("the large message is listed");
}

/// Serves a test server on a real socket, sends a download of an attachment of
/// `size` bytes (sending time: 1 second plus one per `rate` bytes) with `GET
/// /api/v1/health` pipelined behind it, and reads about 40 KiB a second
/// (always within the write timeout) until the connection ends.
///
/// `socket_buffer` fixes the size of the operating system's buffers on both
/// ends of the connection; `None` leaves them to the system. A client on Linux
/// still reads what its own receive buffer took before the server reset the
/// connection, and that buffer may be several MiB where the system allows it:
/// at 40 KiB a second, more than half a minute of reading after the server's
/// end is gone.
async fn slow_pipelined_download(
    size: usize,
    rate: u64,
    socket_buffer: Option<u32>,
) -> SlowDownload {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use wemailit_server::serve::{serve, ServeLimits};
    let (fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.download_send_time = std::time::Duration::from_secs(1);
        o.download_min_rate = rate;
        o
    })
    .await;
    fakes
        .imap
        .add_raw_message("INBOX", &large_attachment_message(size));
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (path, length) = large_attachment(&mut ada).await;
    // Set before listening: accepted connections take the listener's size.
    let server_socket = tokio::net::TcpSocket::new_v4().unwrap();
    let client_socket = tokio::net::TcpSocket::new_v4().unwrap();
    if let Some(bytes) = socket_buffer {
        server_socket.set_send_buffer_size(bytes).unwrap();
        client_socket.set_recv_buffer_size(bytes).unwrap();
    }
    server_socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = server_socket.listen(16).unwrap();
    let addr = listener.local_addr().unwrap();
    let limits = ServeLimits {
        write_timeout: std::time::Duration::from_secs(30),
        ..ServeLimits::default()
    };
    tokio::spawn(serve(
        listener,
        s.app.clone(),
        limits,
        std::future::pending(),
    ));
    let cookies: Vec<String> = ada
        .cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    let requests = format!(
        "GET {path} HTTP/1.1\r\nHost: webmail.example.com\r\nCookie: {}\r\n\r\n\
         GET /api/v1/health HTTP/1.1\r\nHost: webmail.example.com\r\n\r\n",
        cookies.join("; ")
    );
    let deadline = std::time::Duration::from_secs(1 + length.div_ceil(rate));
    let mut stream = client_socket.connect(addr).await.unwrap();
    let started = tokio::time::Instant::now();
    stream.write_all(requests.as_bytes()).await.unwrap();
    let mut received = Vec::new();
    let mut slot_before_deadline = None;
    let mut slot_after_deadline = None;
    let mut buf = [0u8; 2048];
    let ended = loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break started.elapsed(),
            Ok(n) => received.extend_from_slice(&buf[..n]),
        }
        let elapsed = started.elapsed();
        if slot_before_deadline.is_none() && elapsed + std::time::Duration::from_secs(1) >= deadline
        {
            slot_before_deadline = Some(s.state.downloads_running());
        }
        if slot_after_deadline.is_none() && elapsed >= deadline + std::time::Duration::from_secs(2)
        {
            slot_after_deadline = Some(s.state.downloads_running());
        }
        assert!(
            elapsed < std::time::Duration::from_secs(40),
            "the connection outlived its deadline ({deadline:?}): {elapsed:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let outcome = SlowDownload {
        deadline,
        ended,
        slot_before_deadline: slot_before_deadline.unwrap_or(usize::MAX),
        slot_after_deadline,
        received,
    };
    eprintln!(
        "{size} bytes, deadline {deadline:?}: the connection ended after {ended:?}, {} bytes \
         received, {} responses, slots one second before the deadline {}, two seconds after \
         {:?}",
        outcome.received.len(),
        outcome.responses(),
        outcome.slot_before_deadline,
        outcome.slot_after_deadline,
    );
    // Whatever happened, the slot is free once the connection has ended.
    let free = async {
        while s.state.downloads_running() != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), free)
        .await
        .expect("the slot is released with the connection");
    outcome
}

/// The finding this test settles: a download, with a cheap request pipelined
/// behind it, to a client that reads more slowly than the download's deadline
/// allows (always within the write timeout). The pipelined request must not be
/// read, so it cannot lift the deadline: the download answers `Connection:
/// close`, the pipelined request is never answered, and the server-side
/// connection (with the download's slot and every byte it still queues) is gone
/// by the deadline. The attachment is small enough to be handed to the HTTP
/// layer and the operating system long before the client has read it; what the
/// operating system already took still reaches the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pipelined_request_does_not_lift_the_download_deadline() {
    let seen = slow_pipelined_download(512 * 1024, 64 * 1024, None).await;
    let text = String::from_utf8_lossy(&seen.received);
    assert!(
        text.starts_with("HTTP/1.1 200"),
        "{}",
        &text[..text.len().min(200)]
    );
    assert!(
        text.to_ascii_lowercase()
            .contains("\r\nconnection: close\r\n"),
        "the download closes the connection"
    );
    assert_eq!(
        seen.responses(),
        1,
        "the pipelined request is never answered"
    );
    assert_eq!(
        seen.slot_after_deadline.unwrap_or(0),
        0,
        "the server-side connection and its slot are gone by the deadline"
    );
}

/// An attachment too large to be queued at once: the connection is ended at
/// the deadline while the server still sends, and the slot is held until then.
/// The client may see the end a little later: it reads slowly, and first gets
/// what the operating system had already taken from the server. What must hold
/// at the deadline is the server's side: the slot is free again. Small socket
/// buffers keep both true whatever the system's defaults: the server cannot
/// hand everything over early, and the client has little left to read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_reader_is_cut_off_at_the_download_deadline() {
    const SIZE: usize = 4 * 1024 * 1024;
    let seen = slow_pipelined_download(SIZE, 512 * 1024, Some(64 * 1024)).await;
    assert_eq!(seen.responses(), 1);
    assert!(
        seen.ended + std::time::Duration::from_millis(500) >= seen.deadline
            && seen.ended <= seen.deadline + std::time::Duration::from_secs(6),
        "the connection ends at the deadline ({:?}): {:?}",
        seen.deadline,
        seen.ended
    );
    assert_eq!(
        seen.slot_after_deadline.unwrap_or(0),
        0,
        "the server-side connection and its slot are gone by the deadline"
    );
    assert!(
        seen.received.len() < SIZE,
        "the slow reader did not get it all"
    );
    assert_eq!(
        seen.slot_before_deadline, 1,
        "the slot is held while the connection still sends"
    );
}

/// More than the per-person download rate (60 a minute by default; 2 here) is
/// refused with `429 rate_limited`.
#[tokio::test]
async fn downloads_are_rate_limited_per_person() {
    let (_fakes, s) = mailfake::start_with(
        FakeSmtpOptions::default(),
        |o| o,
        |b| {
            let mut policies = wemailit_server::throttle::Policies::default();
            policies.mail_download.max = 2;
            b.throttle(&policies)
        },
    )
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let path = attachment_path(&inbox_messages(&mut ada).await[0], 0);
    assert_safe_download(&ada.get(&path).await);
    assert_safe_download(&ada.get(&path).await);
    let r = ada.get(&path).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    assert!(r.headers.get(header::RETRY_AFTER).is_some());
    // Someone else has their own budget.
    let bea_path = attachment_path(&inbox_messages(&mut bea).await[0], 0);
    assert_safe_download(&bea.get(&bea_path).await);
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

/// A link in a message opens a top-level navigation that carries the session
/// cookie (`SameSite=Lax`): the browser marks it as not same-origin, and the
/// download (like every other mail read) is refused, before anything is looked
/// up. The app's own `fetch` is same-origin.
#[tokio::test]
async fn mail_reads_from_outside_the_app_are_refused() {
    let (_fake, s) = mailfake::start().await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let message = inbox_messages(&mut ada).await[0].clone();
    let reads = [
        attachment_path(&message, 0),
        attachment_path("987654321", 0),
        archive_path(&message),
        format!("/api/v1/mail/messages/{message}/body"),
        "/api/v1/mail/accounts".to_owned(),
    ];
    for site in ["cross-site", "same-site", "none"] {
        for path in &reads {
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
            assert_eq!(r.headers.get(header::CONTENT_DISPOSITION), None);
        }
    }
    let r = ada
        .send(
            Method::GET,
            &attachment_path(&message, 0),
            None,
            &[
                ("sec-fetch-site", "same-origin"),
                ("sec-fetch-mode", "cors"),
            ],
        )
        .await;
    assert_safe_download(&r);
    // Clients that are not browsers send no such header.
    assert_safe_download(&ada.get(&attachment_path(&message, 0)).await);
}
