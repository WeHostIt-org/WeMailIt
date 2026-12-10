//! Sending: `POST /mail/accounts/{accountId}/send`, `GET /mail/limits` and `GET
//! /mail/accounts/{accountId}/sent-copies/{idempotencyKey}`, against the engine's
//! fake IMAP and SMTP servers over TLS (see `common/mailfake.rs`).

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeSmtpOptions;
use wemailit_core::EngineLimits;
use wemailit_server::mail::MailOptions;
use wemailit_server::throttle::Policies;

const HTML_MARKER: &str = "Html-Body-Marker-5h2Q";
const TEXT_MARKER: &str = "Text-Body-Marker-8k1Z";

/// Signs in with Mailbox Login and syncs, so the Sent folder is known.
async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let account = account_of(&mut c).await;
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

async fn account_of(c: &mut Client<'_>) -> String {
    c.first_account().await
}

/// The person's newest INBOX message id.
async fn inbox_message(c: &mut Client<'_>, account: &str) -> String {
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
    let conv = page["items"][0]["id"].as_str().unwrap().to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conv}"))
        .await
        .json();
    conv["messages"][0]["id"].as_str().unwrap().to_owned()
}

fn draft(key: &str, to: &[&str]) -> Value {
    json!({
        "idempotencyKey": key,
        "to": to.iter().map(|a| json!({ "address": a })).collect::<Vec<_>>(),
        "subject": "Lunch On Friday",
        "text": format!("See you there. {TEXT_MARKER}"),
    })
}

async fn send(c: &mut Client<'_>, account: &str, body: &Value) -> Res {
    c.post(&format!("/api/v1/mail/accounts/{account}/send"), body)
        .await
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn field_codes(r: &Res) -> Vec<(String, String)> {
    r.json()["fields"].as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .map(|f| {
                (
                    f["field"].as_str().unwrap().to_owned(),
                    f["code"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    })
}

#[tokio::test]
async fn sends_once_reports_the_sent_copy_and_replays_the_same_key() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;

    let mut body = draft("press-1", &[BEA]);
    body["from"] = json!({ "name": "Ada L.", "address": ADA.to_uppercase() });
    body["cc"] = json!([{ "name": "Carl", "address": "carl@example.net" }]);
    body["bcc"] = json!([{ "address": "hidden@example.net" }]);
    body["html"] = json!(format!("<p>See you there. {HTML_MARKER}</p>"));
    body["attachments"] = json!([{ "filename": "menu.pdf", "contentType": "application/pdf",
        "contentBase64": b64(b"%PDF-1.4 tiny") }]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let first = r.json();
    assert_eq!(first["replayed"], false);
    assert_ne!(first["messageId"], "");
    let mut accepted: Vec<&str> = first["accepted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    accepted.sort_unstable();
    assert_eq!(
        accepted,
        ["bea@example.org", "carl@example.net", "hidden@example.net"]
    );
    assert_eq!(first["rejected"], json!([]));
    assert_eq!(first["sentCopy"]["status"], "saved", "{}", r.body);
    assert!(first["sentCopy"]["folderId"].is_string());

    // Exactly one transmission, to all three; Bcc in no header.
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].from, ADA);
    assert_eq!(sent[0].recipients.len(), 3);
    let data = String::from_utf8_lossy(&sent[0].data);
    let headers = data.split("\r\n\r\n").next().unwrap();
    assert!(!headers.contains("hidden@example.net"), "{headers}");
    assert!(headers.contains("Ada L."), "{headers}");
    assert!(data.contains(HTML_MARKER));

    // The Sent copy can be asked for again.
    let key_url = format!("/api/v1/mail/accounts/{account}/sent-copies/press-1");
    let copy = a.get(&key_url).await;
    assert_eq!(copy.status, StatusCode::OK, "{}", copy.body);
    assert_eq!(copy.json(), first["sentCopy"]);

    // The same key again: nothing is sent, the first answer is replayed.
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["replayed"], true);
    assert_eq!(r.json()["messageId"], first["messageId"]);
    assert_eq!(r.json()["sentCopy"]["status"], "saved");
    assert_eq!(fakes.smtp.messages().len(), 1, "never sent twice");

    // Another person cannot see the Sent copy.
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let other = b.get(&key_url).await;
    let missing = a
        .get(&format!(
            "/api/v1/mail/accounts/{account}/sent-copies/no-such-key"
        ))
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert_eq!(other.body, missing.body);

    // No response echoed the message content.
    for entry in &a.log {
        assert!(!entry.contains(HTML_MARKER), "{entry}");
        assert!(!entry.contains(TEXT_MARKER), "{entry}");
        assert!(!entry.contains("Lunch On Friday"), "{entry}");
        assert!(!entry.contains("menu.pdf"), "{entry}");
    }
}

#[tokio::test]
async fn a_sent_message_never_carries_the_signature_marker_or_its_name() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let mut body = draft("sig-1", &[BEA]);
    // Any client, or an older draft, may still put the name in the marker.
    body["html"] = json!(format!(
        "<p>Hi {HTML_MARKER}</p><div data-wemailit-signature=\"Private Sig Name\">\
         <div><b>Ada</b></div></div>"
    ));
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    let data = String::from_utf8_lossy(&sent[0].data);
    assert!(data.contains(HTML_MARKER), "{data}");
    assert!(data.contains("<div><div><b>Ada</b></div></div>"), "{data}");
    assert!(!data.contains("wemailit-signature"), "{data}");
    assert!(!data.contains("Private Sig Name"), "{data}");
}

#[tokio::test]
async fn a_pending_sent_copy_can_be_asked_for_later() {
    let (_fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |o| MailOptions {
        sent_copy_wait: Duration::ZERO,
        ..o
    })
    .await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let r = send(&mut a, &account, &draft("press-pending", &[BEA])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let first = r.json()["sentCopy"]["status"].as_str().unwrap().to_owned();
    assert!(first == "pending" || first == "saved", "{first}");
    let url = format!("/api/v1/mail/accounts/{account}/sent-copies/press-pending");
    let mut status = String::new();
    for _ in 0..100 {
        let r = a.get(&url).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        status = r.json()["status"].as_str().unwrap().to_owned();
        if status != "pending" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "saved");
}

#[tokio::test]
async fn refused_recipients_are_reported() {
    let smtp = FakeSmtpOptions {
        reject: vec![(
            "nobody@example.net".to_owned(),
            "550 5.1.1 No such user here".to_owned(),
        )],
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;

    // Some refused: sent to the others.
    let r = send(
        &mut a,
        &account,
        &draft("partial", &[BEA, "nobody@example.net"]),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["accepted"], json!([BEA]));
    assert_eq!(v["rejected"][0]["address"], "nobody@example.net");
    assert_eq!(v["rejected"][0]["code"], 550);
    assert!(v["rejected"][0]["reason"].is_string());
    assert_eq!(fakes.smtp.messages().len(), 1);

    // All refused: nothing sent, 422 naming the recipient's place.
    let mut body = draft("all-refused", &[]);
    body["cc"] = json!([{ "address": "nobody@example.net" }]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "recipients_refused");
    assert_eq!(field_codes(&r), [("cc[0]".to_owned(), "550".to_owned())]);
    assert_eq!(fakes.smtp.messages().len(), 1);
}

#[tokio::test]
async fn an_unknown_outcome_is_distinct_and_never_resent() {
    let smtp = FakeSmtpOptions {
        drop_after_data: true,
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let body = draft("maybe-sent", &[BEA]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{}", r.body);
    assert_eq!(r.code(), "send_outcome_unknown");
    let connections = fakes.smtp.connections();
    assert!(connections >= 1);

    // The same key again: the same answer, and the mail server is not contacted.
    let again = send(&mut a, &account, &body).await;
    assert_eq!(again.status, StatusCode::BAD_GATEWAY, "{}", again.body);
    assert_eq!(again.code(), "send_outcome_unknown");
    assert_eq!(fakes.smtp.connections(), connections, "never sent again");

    // There is no Sent copy to ask for.
    let r = a
        .get(&format!(
            "/api/v1/mail/accounts/{account}/sent-copies/maybe-sent"
        ))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_field_is_validated_without_echoing_values() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;

    let body = json!({
        "idempotencyKey": "fields-1",
        "from": { "address": "someone-else@example.com" },
        "to": [{ "address": "not an address" }, { "address": "x@y.z\r\nBcc: evil@example.net" }],
        "cc": [{ "name": "Line\nBreak", "address": "carl@example.net" }],
        "subject": "Hello\r\nBcc: evil@example.net",
        "text": "Hi",
        "attachments": [
            { "filename": "a.txt", "contentType": "text/plain; charset=utf-8", "contentBase64": "aGk=" },
            { "filename": "b.txt", "contentType": "text/plain", "contentBase64": "not base64!" },
            { "filename": "", "contentType": "text/plain", "contentBase64": "aGk=" },
        ],
    });
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    let codes = field_codes(&r);
    for expected in [
        ("from.address", "not_allowed"),
        ("to[0].address", "invalid"),
        ("to[1].address", "invalid"),
        ("cc[0].name", "invalid"),
        ("subject", "invalid"),
        ("attachments[0].contentType", "invalid"),
        ("attachments[1].contentBase64", "invalid"),
        ("attachments[2].filename", "invalid"),
    ] {
        assert!(
            codes.contains(&(expected.0.to_owned(), expected.1.to_owned())),
            "{expected:?} not in {codes:?}"
        );
    }
    assert!(!r.body.contains("evil@example.net"), "{}", r.body);
    assert!(!r.body.contains("someone-else"), "{}", r.body);

    // No recipients.
    let r = send(&mut a, &account, &draft("fields-2", &[])).await;
    assert_eq!(field_codes(&r), [("to".to_owned(), "required".to_owned())]);

    // A bad idempotency key.
    let r = send(&mut a, &account, &draft("has a space", &[BEA])).await;
    assert_eq!(
        field_codes(&r),
        [("idempotencyKey".to_owned(), "invalid".to_owned())]
    );

    // No idempotency key, an unknown field, or not JSON: 400.
    let mut body = draft("x", &[BEA]);
    body.as_object_mut().unwrap().remove("idempotencyKey");
    let r = send(&mut a, &account, &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_REQUEST, "invalid_body")
    );
    let mut body = draft("x", &[BEA]);
    body["replyTo"] = json!([]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_REQUEST, "invalid_body")
    );
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/send"),
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Too many recipients.
    let many: Vec<String> = (0..101).map(|i| format!("p{i}@example.net")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let r = send(&mut a, &account, &draft("fields-3", &many)).await;
    assert_eq!(
        field_codes(&r),
        [("recipients".to_owned(), "too_many".to_owned())]
    );

    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
}

#[tokio::test]
async fn replies_link_only_to_ones_own_messages() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let b_account = account_of(&mut b).await;
    let foreign = inbox_message(&mut b, &b_account).await;
    assert_ne!(own, foreign);

    let with_link = |key: &str, id: &str| {
        let mut body = draft(key, &[BEA]);
        body["link"] = json!({ "kind": "reply", "messageId": id });
        body
    };
    let r_foreign = send(&mut a, &account, &with_link("link-1", &foreign)).await;
    let r_missing = send(&mut a, &account, &with_link("link-2", "987654321")).await;
    let r_bad = send(&mut a, &account, &with_link("link-3", "abc")).await;
    assert_eq!(r_foreign.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        field_codes(&r_foreign),
        [("link.messageId".to_owned(), "not_found".to_owned())]
    );
    assert_eq!(r_foreign.body, r_missing.body);
    assert_eq!(r_foreign.body, r_bad.body);
    assert_eq!(fakes.smtp.messages().len(), 0);

    // Another person's account is not found, like a missing one.
    let r = send(&mut a, &b_account, &draft("acct-1", &[BEA])).await;
    let r2 = send(&mut a, "987654321", &draft("acct-2", &[BEA])).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body, r2.body);

    // One's own message: a threaded reply.
    let r = send(&mut a, &account, &with_link("link-4", &own)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let data = String::from_utf8_lossy(&fakes.smtp.messages()[0].data).to_string();
    assert!(data.contains("In-Reply-To: <first@example.org>"), "{data}");
}

#[tokio::test]
async fn the_limits_come_from_the_engine() {
    let (_fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let r = a.get("/api/v1/mail/limits").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let l = EngineLimits::default();
    assert_eq!(
        r.json(),
        json!({
            "maxMessageBytes": l.max_draft_size,
            "maxAttachmentBytes": l.max_attachment_size,
            "maxAttachments": l.max_attachments,
            "maxRecipients": l.max_recipients,
            "maxRequestBytes": 2 * l.max_draft_size + 1024 * 1024,
            "maxActionMessages": l.max_action_messages,
            "maxPictureBytes": wemailit_core::MAX_PICTURE_BYTES,
            "maxPictures": wemailit_core::MAX_PICTURES_IN_TEXT,
        })
    );
}

#[tokio::test]
async fn large_bodies_are_allowed_on_this_route_only() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let file = vec![0x5a_u8; 1024 * 1024];
    let mut body = draft("big-1", &[BEA]);
    body["attachments"] = json!([{ "filename": "big.bin",
        "contentType": "application/octet-stream", "contentBase64": b64(&file) }]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);

    // Everywhere else the 64 KiB limit still applies.
    let r = a
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": "x".repeat(70 * 1024), "newPassword": "y" }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    let r = s
        .client()
        .post(
            "/api/v1/auth/login",
            &json!({ "email": ADA, "password": "x".repeat(70 * 1024) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn bodies_and_drafts_over_the_limits_are_refused() {
    let mut limits = EngineLimits::default();
    limits.max_draft_size = 256 * 1024;
    limits.max_attachment_size = 128 * 1024;
    let (fakes, s) =
        mailfake::start_with_smtp(FakeSmtpOptions::default(), |o| MailOptions { limits, ..o })
            .await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let l = a.get("/api/v1/mail/limits").await.json();
    assert_eq!(l["maxRequestBytes"], 512 * 1024 + 1024 * 1024);

    // Over the request limit: refused while reading, before parsing.
    let mut body = draft("huge", &[BEA]);
    body["text"] = json!("x".repeat(1600 * 1024));
    let r = send(&mut a, &account, &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
        "{}",
        r.body
    );
    // A declared length over the limit is refused before anything is read.
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/send"),
            Some(&draft("declared", &[BEA])),
            &[("content-length", "99999999")],
        )
        .await;
    assert_eq!(r.code(), "payload_too_large");

    // Within the request limit but over the draft limits.
    let mut body = draft("file", &[BEA]);
    body["attachments"] = json!([{ "filename": "f.bin", "contentType": "application/octet-stream",
        "contentBase64": b64(&vec![1u8; 130 * 1024]) }]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large")
    );
    assert_eq!(
        field_codes(&r),
        [("attachments[0]".to_owned(), "too_large".to_owned())]
    );
    let mut body = draft("total", &[BEA]);
    let part = json!({ "filename": "f.bin", "contentType": "application/octet-stream",
        "contentBase64": b64(&vec![1u8; 100 * 1024]) });
    body["attachments"] = json!([part.clone(), part.clone(), part]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.code(), "message_too_large");
    assert_eq!(
        field_codes(&r),
        [("message".to_owned(), "too_large".to_owned())]
    );
    assert_eq!(fakes.smtp.messages().len(), 0);
}

#[tokio::test]
async fn sending_is_rate_limited_per_person_but_repeats_are_not() {
    let mut policies = Policies::default();
    policies.mail_send.max = 2;
    policies.mail_send_recipients.max = 5;
    let (fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;

    assert_eq!(
        send(&mut a, &account, &draft("r1", &[BEA])).await.status,
        StatusCode::OK
    );
    // Refused requests do not count.
    let bad = send(&mut a, &account, &draft("r-bad", &["nope"])).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        send(&mut a, &account, &draft("r2", &[BEA])).await.status,
        StatusCode::OK
    );
    let r = send(&mut a, &account, &draft("r3", &[BEA])).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    assert!(r.headers.contains_key("retry-after"));
    // A repeat of an answered send still gets its answer.
    let r = send(&mut a, &account, &draft("r1", &[BEA])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["replayed"], true);
    assert_eq!(fakes.smtp.messages().len(), 2);

    // Another person has their own limits; the recipient budget counts
    // recipients.
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let b_account = account_of(&mut b).await;
    let r = send(
        &mut b,
        &b_account,
        &draft("b1", &[ADA, "c@example.net", "d@example.net"]),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(
        &mut b,
        &b_account,
        &draft("b2", &[ADA, "c@example.net", "d@example.net"]),
    )
    .await;
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(fakes.smtp.messages().len(), 3);
}

#[tokio::test]
async fn one_send_at_a_time_per_person() {
    let smtp = FakeSmtpOptions {
        hold_after_data: true,
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let mut a2 = s.client();
    a2.cookies = a.cookies.clone();
    a2.csrf = a.csrf.clone();
    let (reached, release) = fakes.smtp.held().unwrap();

    let first_body = draft("slow-1", &[BEA]);
    let second_body = draft("slow-2", &[BEA]);
    let first = send(&mut a, &account, &first_body);
    let second = async {
        reached.notified().await;
        let r = send(&mut a2, &account, &second_body).await;
        release.notify_one();
        r
    };
    let (first, second) = tokio::join!(first, second);
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(
        (second.status, second.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "mail_busy"),
        "{}",
        second.body
    );
    assert_eq!(second.headers["retry-after"], "5");
    assert_eq!(fakes.smtp.messages().len(), 1);
}

#[tokio::test]
async fn a_refused_smtp_sign_in_keeps_the_password_and_the_session() {
    let smtp = FakeSmtpOptions {
        users: vec![(
            "someone-else@example.net".to_owned(),
            "Other-Secret-1x".to_owned(),
        )],
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let stored = stored_password_versions(&s).await;

    let r = send(&mut a, &account, &draft("press-auth", &[BEA])).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "send_sign_in_rejected", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
    assert_eq!(stored_password_versions(&s).await, stored, "password kept");

    // The Mailbox Login session goes on and the stored password still syncs.
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// The stored mail password versions (to see that one was neither deleted nor
/// replaced).
async fn stored_password_versions(s: &TestServer) -> Vec<i64> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare("SELECT version FROM mail_secrets ORDER BY version")?;
            let rows = stmt
                .query_map([], |r| r.get(0))?
                .collect::<Result<Vec<i64>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap()
}

/// Only an SMTP `535` is a rejected sign-in. A temporary failure (`454`, other
/// `4xx`) or `534` is `502 mail_server_unavailable`: nothing is sent, the stored
/// password is kept and the session goes on.
#[tokio::test]
async fn a_temporary_smtp_sign_in_failure_is_not_a_rejection() {
    for reply in [
        "454 4.7.0 Temporary authentication failure",
        "421 4.3.0 Try again later",
        "534 5.7.9 Authentication mechanism is too weak",
    ] {
        let smtp = FakeSmtpOptions {
            auth_reply: Some(reply.to_owned()),
            ..FakeSmtpOptions::default()
        };
        let (fakes, s) = mailfake::start_with_smtp(smtp, |o| o).await;
        let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
        let account = account_of(&mut a).await;
        let stored = stored_password_versions(&s).await;
        assert_eq!(stored.len(), 1);

        let r = send(&mut a, &account, &draft("press-temp", &[BEA])).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::BAD_GATEWAY, "mail_server_unavailable"),
            "{reply}: {}",
            r.body
        );
        assert_eq!(fakes.smtp.messages().len(), 0, "{reply}: nothing was sent");
        assert_eq!(stored_password_versions(&s).await, stored, "{reply}");
        assert_eq!(
            a.get("/api/v1/auth/session").await.status,
            StatusCode::OK,
            "{reply}: the session goes on"
        );
    }
}

/// The conversation of `message`'s Inbox listing entry and the message's flags.
async fn marks(c: &mut Client<'_>, account: &str) -> (Value, Value) {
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
    let item = page["items"][0].clone();
    let conv = c
        .get(&format!(
            "/api/v1/mail/conversations/{}",
            item["id"].as_str().unwrap()
        ))
        .await
        .json();
    (item, conv["messages"][0]["flags"].clone())
}

/// [`marks`] once `done` holds for them: the mark lands after the Sent copy's
/// outcome, in the background.
async fn marks_when(
    c: &mut Client<'_>,
    account: &str,
    done: impl Fn(&Value, &Value) -> bool,
) -> (Value, Value) {
    for _ in 0..500 {
        let (item, flags) = marks(c, account).await;
        if done(&item, &flags) {
            return (item, flags);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the mark did not arrive");
}

#[tokio::test]
async fn a_reply_and_a_forward_mark_the_original() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let (item, flags) = marks(&mut a, &account).await;
    assert_eq!(
        (&item["answered"], &item["forwarded"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(
        (&flags["answered"], &flags["forwarded"]),
        (&json!(false), &json!(false))
    );

    let mut body = draft("mark-1", &[BEA]);
    body["link"] = json!({ "kind": "reply", "messageId": own });
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["sentCopy"]["status"], "saved", "{}", r.body);
    // The list row and the flags come from two requests, so the mark can land
    // between them: wait until both show it.
    let (item, flags) = marks_when(&mut a, &account, |i, f| {
        i["answered"] == true && f["answered"] == true
    })
    .await;
    let uid = fakes.imap.uids("INBOX")[0];
    let server = fakes.imap.flags("INBOX", uid).unwrap();
    assert!(server.iter().any(|f| f == "\\Answered"), "{server:?}");
    assert_eq!(item["answered"], true);
    assert_eq!(flags["answered"], true);
    assert_eq!(flags["forwarded"], false);

    let mut body = draft("mark-2", &[BEA]);
    body["link"] = json!({ "kind": "forward", "messageId": own });
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (item, flags) = marks_when(&mut a, &account, |i, f| {
        i["forwarded"] == true && f["forwarded"] == true
    })
    .await;
    let server = fakes.imap.flags("INBOX", uid).unwrap();
    assert!(server.iter().any(|f| f == "$Forwarded"), "{server:?}");
    assert_eq!(
        (&item["answered"], &item["forwarded"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(flags["forwarded"], true);
}

/// A refused mark never fails the send.
#[tokio::test]
async fn a_mark_the_mail_server_refuses_does_not_fail_the_send() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    fakes.imap.fail_next("UID STORE", "NO [NOPERM] Denied");
    let mut body = draft("mark-refused", &[BEA]);
    body["link"] = json!({ "kind": "reply", "messageId": own });
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["sentCopy"]["status"], "saved", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
    for _ in 0..500 {
        if fakes.imap.received("STORE") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(fakes.imap.received("STORE"), "the mark was tried");
    let (_, flags) = marks(&mut a, &account).await;
    assert_eq!(flags["answered"], false);
}

/// Finding M1: a retry of a forward with files, after the answer was lost and
/// the original was deleted meanwhile, learns that the message went out; it is
/// neither refused nor sent again.
#[tokio::test]
async fn a_retried_forward_learns_its_outcome_after_the_original_is_gone() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let mut body = draft("fwd-retry", &[BEA]);
    body["link"] = json!({ "kind": "forward", "messageId": own });
    body["forwardAttachments"] = json!([0]);
    let first = send(&mut a, &account, &body).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);

    // The original goes, on the server and (after a sync) here.
    marks_when(&mut a, &account, |_, f| f["forwarded"] == true).await;
    let uid = fakes.imap.uids("INBOX")[0];
    fakes.imap.expunge("INBOX", uid);
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let gone = a.get(&format!("/api/v1/mail/messages/{own}/body")).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);

    let fetches = fakes.imap.count("UID FETCH");
    let again = send(&mut a, &account, &body).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.json()["replayed"], true);
    assert_eq!(again.json()["messageId"], first.json()["messageId"]);
    assert_eq!(fakes.smtp.messages().len(), 1, "sent once");
    assert_eq!(fakes.imap.count("UID FETCH"), fetches, "nothing refetched");
}

/// Findings L2 and L11: the send budget is checked before the original of a
/// forward is read, so refused forwards cannot make the server download it
/// over and over.
#[tokio::test]
async fn the_send_budget_is_checked_before_the_original_is_read() {
    let mut policies = Policies::default();
    policies.mail_send.max = 1;
    let (fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let r = send(&mut a, &account, &draft("budget-1", &[BEA])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let fetches = fakes.imap.count("UID FETCH");
    let mut body = draft("budget-2", &[BEA]);
    body["link"] = json!({ "kind": "forward", "messageId": own });
    body["forwardAttachments"] = json!([7]);
    for _ in 0..3 {
        let r = send(&mut a, &account, &body).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            "{}",
            r.body
        );
    }
    assert_eq!(
        fakes.imap.count("UID FETCH"),
        fetches,
        "the original was not read"
    );
    assert_eq!(fakes.smtp.messages().len(), 1);
}

#[tokio::test]
async fn a_forward_sends_the_originals_files_by_reference() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let attachments = a
        .get(&format!("/api/v1/mail/messages/{own}/body"))
        .await
        .json()["attachments"]
        .clone();
    assert_eq!(attachments[0]["filename"], "a.pdf", "{attachments}");

    let mut body = draft("fwd-files", &[BEA]);
    body["link"] = json!({ "kind": "forward", "messageId": own });
    body["forwardAttachments"] = json!([0]);
    body["attachments"] = json!([{ "filename": "mine.txt", "contentType": "text/plain",
        "contentBase64": b64(b"mine") }]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    let data = String::from_utf8_lossy(&sent[0].data).to_string();
    assert!(
        data.contains("a.pdf") && data.contains("mine.txt"),
        "{data}"
    );
    assert!(data.contains(&b64(b"%PDF-1.4\n")), "{data}");
    // The send's answer names no file.
    assert!(
        !r.body.contains("a.pdf") && !r.body.contains("mine.txt"),
        "{}",
        r.body
    );
}

/// Forwarded files must be the named original's own files, of this account:
/// another person's message answers like a missing one, and bad indices,
/// duplicates, files with a reply, too many files and files over the limits
/// are refused, all before anything is sent.
#[tokio::test]
async fn forwarded_files_are_checked() {
    let (fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.limits.max_attachments = 3;
        o
    })
    .await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let b_account = account_of(&mut b).await;
    let foreign = inbox_message(&mut b, &b_account).await;
    let forward = |key: &str, id: &str, files: Value| {
        let mut body = draft(key, &[BEA]);
        body["link"] = json!({ "kind": "forward", "messageId": id });
        body["forwardAttachments"] = files;
        body
    };

    let r_foreign = send(&mut a, &account, &forward("f-1", &foreign, json!([0]))).await;
    let r_missing = send(&mut a, &account, &forward("f-2", "987654321", json!([0]))).await;
    assert_eq!(r_foreign.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        field_codes(&r_foreign),
        [("link.messageId".to_owned(), "not_found".to_owned())]
    );
    assert_eq!(r_foreign.body, r_missing.body);

    let r = send(&mut a, &account, &forward("f-3", &own, json!([7]))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        field_codes(&r),
        [("forwardAttachments[0]".to_owned(), "not_found".to_owned())]
    );
    let r = send(&mut a, &account, &forward("f-4", &own, json!([0, 0]))).await;
    assert_eq!(
        field_codes(&r),
        [("forwardAttachments[1]".to_owned(), "duplicate".to_owned())]
    );
    let mut reply = forward("f-5", &own, json!([0]));
    reply["link"]["kind"] = json!("reply");
    let r = send(&mut a, &account, &reply).await;
    assert_eq!(
        field_codes(&r),
        [("forwardAttachments".to_owned(), "not_allowed".to_owned())]
    );
    let mut plain = draft("f-6", &[BEA]);
    plain["forwardAttachments"] = json!([0]);
    let r = send(&mut a, &account, &plain).await;
    assert_eq!(
        field_codes(&r),
        [("forwardAttachments".to_owned(), "not_allowed".to_owned())]
    );
    let many: Vec<u32> = (0..100_000).collect();
    let r = send(&mut a, &account, &forward("f-7", &own, json!(many))).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        field_codes(&r),
        [("attachments".to_owned(), "too_many".to_owned())]
    );
    let mut mixed = forward("f-8", &own, json!([0]));
    mixed["attachments"] = json!([
        { "filename": "1.txt", "contentType": "text/plain", "contentBase64": b64(b"1") },
        { "filename": "2.txt", "contentType": "text/plain", "contentBase64": b64(b"2") },
        { "filename": "3.txt", "contentType": "text/plain", "contentBase64": b64(b"3") },
    ]);
    let r = send(&mut a, &account, &mixed).await;
    assert_eq!(
        field_codes(&r),
        [("attachments".to_owned(), "too_many".to_owned())]
    );
    for bad in [
        json!([-1]),
        json!(["0"]),
        json!([4_294_967_296_u64]),
        json!(0),
    ] {
        let r = send(&mut a, &account, &forward("f-9", &own, bad)).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::BAD_REQUEST, "invalid_body"),
            "{}",
            r.body
        );
    }
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
    assert!(
        !fakes
            .imap
            .flags("INBOX", fakes.imap.uids("INBOX")[0])
            .unwrap()
            .iter()
            .any(|f| f == "$Forwarded"),
        "nothing was marked"
    );
}

#[tokio::test]
async fn forwarded_files_count_towards_the_size_limits() {
    // a.pdf is 9 bytes.
    let (fakes, s) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.limits.max_attachment_size = 8;
        o
    })
    .await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = account_of(&mut a).await;
    let own = inbox_message(&mut a, &account).await;
    let mut body = draft("size-1", &[BEA]);
    body["link"] = json!({ "kind": "forward", "messageId": own });
    body["forwardAttachments"] = json!([0]);
    let r = send(&mut a, &account, &body).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(r.code(), "message_too_large");
    assert_eq!(
        field_codes(&r),
        [("forwardAttachments[0]".to_owned(), "too_large".to_owned())]
    );

    let (fakes2, s2) = mailfake::start_with_smtp(FakeSmtpOptions::default(), |mut o| {
        o.limits.max_draft_size = 55;
        o
    })
    .await;
    let mut a2 = signed_in(&s2, ADA, ADA_PASSWORD).await;
    let account2 = account_of(&mut a2).await;
    let own2 = inbox_message(&mut a2, &account2).await;
    // Subject and text are 51 bytes: within the limit alone, over it with the file.
    let mut body = draft("size-2", &[BEA]);
    assert!(body["subject"].as_str().unwrap().len() + body["text"].as_str().unwrap().len() <= 55);
    body["link"] = json!({ "kind": "forward", "messageId": own2 });
    body["forwardAttachments"] = json!([0]);
    let r = send(&mut a2, &account2, &body).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(
        field_codes(&r),
        [("message".to_owned(), "too_large".to_owned())]
    );
    assert_eq!(
        fakes.smtp.messages().len() + fakes2.smtp.messages().len(),
        0
    );
}
