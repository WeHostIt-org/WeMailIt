//! Pictures in the text of a message being written (pictures-in-mail.html,
//! decisions 13, 14 and 18): `POST /mail/accounts/{accountId}/drafts` and
//! `POST /mail/accounts/{accountId}/send` with `pictures` and `keptPictures`,
//! against the engine's fake IMAP and SMTP servers. The engine's own tests
//! (`pictures_tests.rs`, `pictures_writing_tests.rs`) cover each format's
//! details; these check the routes: a person reaches only their own drafts,
//! changes need the CSRF token, and the limits hold.

mod common;

use axum::http::StatusCode;
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::{json, Value};

/// The fake's Drafts folder (modified UTF-7 of "Entwürfe").
const DRAFTS: &str = "Entw&APw-rfe";
const CID: &str = "0123456789abcdef0123456789abcdef@wemailit";

async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            axum::http::Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (c, account)
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn fields(r: &Res) -> Vec<(String, String)> {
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

fn seg(marker: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend_from_slice(&u16::try_from(data.len() + 2).unwrap().to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// A 2 x 3 JPEG with its place in an XMP packet and a comment, as a phone
/// might write it.
fn located_jpeg() -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    out.extend(seg(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
    out.extend(seg(
        0xE1,
        b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>SECRET-GPS-51.5N</x:xmpmeta>",
    ));
    out.extend(seg(0xFE, b"SECRET-COMMENT"));
    let mut dqt = vec![0u8];
    dqt.extend([1u8; 64]);
    out.extend(seg(0xDB, &dqt));
    out.extend(seg(0xC0, &[8, 0, 3, 0, 2, 1, 1, 0x11, 0]));
    out.extend(seg(
        0xC4,
        &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5],
    ));
    out.extend(seg(0xDA, &[1, 1, 0, 0, 63, 0]));
    out.extend_from_slice(&[0x12, 0x34, 0x56]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[1, 2, 3, 4]);
    out
}

/// A PNG whose header says `w` x `h` pixels.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(b"IDAT", b"pixels"));
    out.extend(chunk(b"IEND", b""));
    out
}

fn html(cids: &[&str]) -> String {
    let mut out = String::from("<p>The harbour:</p>");
    for cid in cids {
        out.push_str("<div><img src=\"cid:");
        out.push_str(cid);
        out.push_str("\" alt=\"Harbour\"></div>");
    }
    out
}

fn picture(cid: &str, data: &[u8]) -> Value {
    json!({ "contentId": cid, "filename": "harbour.jpg", "contentBase64": b64(data) })
}

fn draft_body(pictures: &[Value], cids: &[&str]) -> Value {
    json!({
        "to": [{ "address": BEA }],
        "subject": "Harbour",
        "text": "The harbour: [Picture: Harbour]",
        "html": html(cids),
        "pictures": pictures,
    })
}

async fn save(c: &mut Client<'_>, account: &str, body: &Value) -> Res {
    c.post(&format!("/api/v1/mail/accounts/{account}/drafts"), body)
        .await
}

/// Every base64 run of a raw message, decoded and joined: a detail in a
/// base64 part is found too.
fn decoded(raw: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(raw);
    let mut out = Vec::new();
    let mut run = String::new();
    for line in text.lines().chain(std::iter::once("")) {
        let line = line.trim_end();
        if !line.is_empty()
            && line
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        {
            run.push_str(line);
        } else if !run.is_empty() {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&run) {
                out.extend(bytes);
            }
            run.clear();
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The picture is uploaded once with the draft, kept from the saved copy by
/// index afterwards, sent in `multipart/related` under its Content-ID, and
/// never with its place: neither in the saved draft nor in what is sent.
#[tokio::test]
async fn a_picture_is_saved_once_kept_by_index_and_sent_without_its_location() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s, ADA, ADA_PASSWORD).await;

    let first = save(
        &mut a,
        &account,
        &draft_body(&[picture(CID, &located_jpeg())], &[CID]),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let saved = first.json();
    let part = saved["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["contentId"] == CID)
        .unwrap_or_else(|| panic!("the picture is listed by its Content-ID: {saved}"))
        .clone();
    assert_eq!(part["inline"], true);
    assert_eq!(part["contentType"], "image/jpeg");
    let index = part["index"].as_u64().unwrap();
    let copy = saved["messageId"].as_str().unwrap().to_owned();
    let draft_id = saved["draftId"].as_str().unwrap().to_owned();
    // The saved copy's picture has no details left.
    let stored = a
        .get(&format!("/api/v1/mail/messages/{copy}/attachments/{index}"))
        .await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
    assert!(
        !stored.body.contains("SECRET"),
        "the saved picture keeps its place"
    );
    assert!(stored.body.contains("JFIF"), "the picture itself is kept");

    // The next save keeps it by index: nothing uploaded again.
    let second = save(
        &mut a,
        &account,
        &json!({
            "draftId": draft_id, "savedCopyId": copy,
            "keptPictures": [{ "index": index }],
            "to": [{ "address": BEA }], "subject": "Harbour", "text": "The harbour",
            "html": html(&[CID]),
        }),
    )
    .await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    let saved = second.json();
    let kept = saved["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["contentId"] == CID)
        .unwrap_or_else(|| panic!("the kept picture is listed: {saved}"))["index"]
        .as_u64()
        .unwrap();
    let copy = saved["messageId"].as_str().unwrap().to_owned();

    // Sent from the saved copy.
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({
                "idempotencyKey": "pictures-1", "to": [{ "address": BEA }],
                "subject": "Harbour", "text": "The harbour", "html": html(&[CID]),
                "draft": { "messageId": copy, "draftId": draft_id, "keptAttachments": [],
                    "keptPictures": [{ "index": kept }] },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    let raw = &sent[0].data;
    let text = String::from_utf8_lossy(raw);
    assert!(text.contains("multipart/related"), "{text}");
    assert!(text.contains(&format!("<{CID}>")), "{text}");
    assert!(!contains(raw, b"SECRET") && !contains(&decoded(raw), b"SECRET"));
    assert!(contains(&decoded(raw), b"JFIF"), "the picture was sent");
}

/// Another person's saved copy is like a missing one: its pictures cannot be
/// kept, and nothing is stored.
#[tokio::test]
async fn a_person_reaches_only_the_pictures_of_their_own_drafts() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s, ADA, ADA_PASSWORD).await;
    let first = save(
        &mut a,
        &account,
        &draft_body(&[picture(CID, &png(2, 3))], &[CID]),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let copy = first.json()["messageId"].as_str().unwrap().to_owned();

    let (mut b, bea_account) = signed_in(&s, BEA, BEA_PASSWORD).await;
    let appends = fakes.imap.count("APPEND");
    let r = save(
        &mut b,
        &bea_account,
        &json!({
            "savedCopyId": copy, "keptPictures": [{ "index": 0 }],
            "text": "x", "html": html(&[CID]),
        }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(
        fields(&r).contains(&("keptPictures[0]".into(), "kept_file_missing".into())),
        "{}",
        r.body
    );
    // Sending from it is refused the same way; nothing is sent.
    let r = b
        .post(
            &format!("/api/v1/mail/accounts/{bea_account}/send"),
            &json!({
                "idempotencyKey": "not-mine", "to": [{ "address": ADA }], "text": "x",
                "html": html(&[CID]),
                "draft": { "messageId": copy, "draftId": null, "keptAttachments": [],
                    "keptPictures": [{ "index": 0 }] },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(fakes.imap.count("APPEND"), appends, "nothing was stored");
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
    // Nor can Bea use Ada's account.
    let r = save(
        &mut b,
        &account,
        &draft_body(&[picture(CID, &png(2, 3))], &[CID]),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1, "only Ada's draft");
}

/// Saving or sending pictures changes something: the CSRF token is needed.
#[tokio::test]
async fn pictures_are_refused_without_the_csrf_token() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s, ADA, ADA_PASSWORD).await;
    let token = a.csrf.take();
    let r = save(
        &mut a,
        &account,
        &draft_body(&[picture(CID, &png(2, 3))], &[CID]),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let mut body = draft_body(&[picture(CID, &png(2, 3))], &[CID]);
    body["idempotencyKey"] = json!("no-token");
    let r = a
        .post(&format!("/api/v1/mail/accounts/{account}/send"), &body)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(fakes.imap.count("APPEND"), 0);
    assert_eq!(fakes.smtp.messages().len(), 0);
    a.csrf = token;
    let r = save(
        &mut a,
        &account,
        &draft_body(&[picture(CID, &png(2, 3))], &[CID]),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// The limits: 50 pictures, 16384 pixels a side, the four types, a
/// Content-ID WeMailIt makes, each picture shown by the text. Nothing is
/// stored or sent when one is refused.
#[tokio::test]
async fn picture_limits_and_types_are_enforced() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s, ADA, ADA_PASSWORD).await;
    let small = png(2, 3);

    let cids: Vec<String> = (0..51).map(|i| format!("{i:032x}@wemailit")).collect();
    let refs: Vec<&str> = cids.iter().map(String::as_str).collect();
    let many: Vec<Value> = cids.iter().map(|c| picture(c, &small)).collect();
    // More than 50 is a limit like the size: 413, the field named.
    let r = save(&mut a, &account, &draft_body(&many, &refs)).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert!(
        fields(&r).contains(&("pictures".into(), "too_many".into())),
        "{}",
        r.body
    );

    let r = save(
        &mut a,
        &account,
        &draft_body(&[picture(CID, &png(20_000, 10))], &[CID]),
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);

    let cases = [
        (
            draft_body(
                &[picture("mine@example.org", &small)],
                &["mine@example.org"],
            ),
            "pictures[0].contentId",
            "invalid",
        ),
        (
            draft_body(
                &[picture(CID, b"<svg xmlns='http://www.w3.org/2000/svg'/>")],
                &[CID],
            ),
            "pictures[0]",
            "not_allowed",
        ),
        (
            draft_body(&[picture(CID, &small)], &[]),
            "pictures[0]",
            "not_in_text",
        ),
        (
            draft_body(&[picture(CID, &small), picture(CID, &small)], &[CID]),
            "pictures[1]",
            "duplicate",
        ),
    ];
    for (body, field, code) in &cases {
        let r = save(&mut a, &account, body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert!(
            fields(&r).contains(&((*field).to_owned(), (*code).to_owned())),
            "{field} {code}: {}",
            r.body
        );
    }
    // Plain text cannot hold pictures.
    let mut plain = draft_body(&[picture(CID, &small)], &[CID]);
    plain["html"] = Value::Null;
    let r = save(&mut a, &account, &plain).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // The same limits when sending.
    let mut body = draft_body(&many, &refs);
    body["idempotencyKey"] = json!("too-many");
    let r = a
        .post(&format!("/api/v1/mail/accounts/{account}/send"), &body)
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert!(
        fields(&r).contains(&("pictures".into(), "too_many".into())),
        "{}",
        r.body
    );
    assert_eq!(fakes.imap.count("APPEND"), 0, "nothing was stored");
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
}
