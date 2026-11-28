//! Drafts saved on the server: `GET`/`POST /mail/accounts/{accountId}/drafts-folder`,
//! `POST /mail/accounts/{accountId}/drafts`, `GET /mail/messages/{messageId}/draft`
//! and sending a saved draft, against the engine's fake IMAP and SMTP servers
//! (see `common/mailfake.rs`). The fake's Drafts folder is `Entwürfe`, marked
//! `\Drafts`. The engine's own tests (`drafts_tests.rs`) cover what is removed
//! and when in detail; these check the routes.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA};
use common::{Client, Res, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeSmtpOptions;
use wemailit_server::throttle::Policies;

/// The fake's Drafts folder (modified UTF-7 of "Entwürfe").
const DRAFTS: &str = "Entw&APw-rfe";
const TEXT_MARKER: &str = "Draft-Text-Marker-3v7Y";
const SUBJECT_MARKER: &str = "Draft-Subject-Marker-6p1N";

async fn signed_in(s: &TestServer) -> (Client<'_>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let r = c
        .send(
            Method::POST,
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

async fn save(c: &mut Client<'_>, account: &str, body: &Value) -> Res {
    c.post(&format!("/api/v1/mail/accounts/{account}/drafts"), body)
        .await
}

/// The folder of `role` in the account.
async fn folder(c: &mut Client<'_>, account: &str, role: &str) -> String {
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == role)
        .unwrap_or_else(|| panic!("no {role} folder: {folders}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one draft's life, read top to bottom
async fn a_draft_is_saved_replaced_opened_listed_and_sent() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;

    // The Drafts folder is found (marked `\Drafts`).
    let r = a
        .get(&format!("/api/v1/mail/accounts/{account}/drafts-folder"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["folder"]["role"], "drafts", "{}", r.body);
    assert_eq!(r.json()["chosen"], false);

    // First save: no recipient needed; one file.
    let first = save(
        &mut a,
        &account,
        &json!({
            "bcc": [{ "address": "hidden@example.net" }],
            "subject": SUBJECT_MARKER,
            "text": format!("Half a thought. {TEXT_MARKER}"),
            "attachments": [{ "filename": "plan.pdf", "contentType": "application/pdf",
                "contentBase64": b64(b"%PDF-1.4 plan") }],
        }),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let saved = first.json();
    let draft_id = saved["draftId"].as_str().unwrap().to_owned();
    assert_eq!(draft_id.len(), 32);
    assert_eq!(saved["revision"], 1);
    assert_eq!(saved["oldCopy"], "none");
    assert!(saved["note"].is_null());
    assert_eq!(saved["attachments"].as_array().unwrap().len(), 1);
    // The answer carries no content of the draft.
    for secret in [SUBJECT_MARKER, TEXT_MARKER, "hidden@example.net"] {
        assert!(!first.body.contains(secret), "{secret} in {}", first.body);
    }
    let copy = saved["messageId"].as_str().unwrap().to_owned();
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1);
    let uid = fakes.imap.uids(DRAFTS)[0];
    let flags = fakes.imap.flags(DRAFTS, uid).unwrap();
    assert!(flags.iter().any(|f| f == "\\Draft"), "{flags:?}");

    // Saving again keeps the file from the saved copy and removes only the
    // old copy, by UID.
    let second = save(
        &mut a,
        &account,
        &json!({
            "draftId": draft_id, "savedCopyId": copy, "keptAttachments": [0],
            "to": [{ "address": BEA }],
            "bcc": [{ "address": "hidden@example.net" }],
            "subject": SUBJECT_MARKER, "text": format!("A whole thought. {TEXT_MARKER}"),
        }),
    )
    .await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    let saved = second.json();
    assert_eq!(saved["draftId"], draft_id.as_str());
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["oldCopy"], "removed", "{}", second.body);
    let copy = saved["messageId"].as_str().unwrap().to_owned();
    let uids = fakes.imap.uids(DRAFTS);
    assert_eq!(uids.len(), 1);
    assert_ne!(uids[0], uid, "the old copy went, the new one stayed");
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
    assert_eq!(fakes.imap.count("UID EXPUNGE"), 1);

    // It opens in the composer, Bcc and file included.
    let opened = a.get(&format!("/api/v1/mail/messages/{copy}/draft")).await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    let d = opened.json();
    assert_eq!(d["draftId"], draft_id.as_str());
    assert_eq!(d["subject"], SUBJECT_MARKER);
    assert!(d["text"].as_str().unwrap().contains("A whole thought."));
    assert_eq!(d["to"][0]["address"], BEA);
    assert_eq!(d["bcc"][0]["address"], "hidden@example.net");
    assert_eq!(d["attachments"][0]["filename"], "plan.pdf");
    assert_eq!(d["editable"], true);
    assert!(d["link"].is_null());

    // The Drafts list names the draft to open.
    let drafts = folder(&mut a, &account, "drafts").await;
    let page = a
        .get(&format!("/api/v1/mail/folders/{drafts}/conversations"))
        .await
        .json();
    assert_eq!(
        page["items"][0]["draft"]["messageId"],
        copy.as_str(),
        "{page}"
    );
    assert_eq!(page["items"][0]["draft"]["to"][0]["address"], BEA);
    // Other folders' rows have no draft entry.
    let inbox = folder(&mut a, &account, "inbox").await;
    let page = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    assert!(page["items"][0].get("draft").is_none(), "{page}");

    // The draft is named by its copy and its draft id: another id (or none
    // for a WeMailIt draft) reads like a missing draft; leaving the id out
    // is a malformed request. Nothing is sent.
    for (wrong, status) in [
        (
            json!({ "messageId": copy, "draftId": "0123456789abcdef0123456789abcdef" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "messageId": copy, "draftId": null }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "messageId": copy }), StatusCode::BAD_REQUEST),
    ] {
        let r = a
            .post(
                &format!("/api/v1/mail/accounts/{account}/send"),
                &json!({
                    "idempotencyKey": "draft-send-wrong", "to": [{ "address": BEA }],
                    "text": "A whole thought.", "draft": wrong,
                }),
            )
            .await;
        assert_eq!(r.status, status, "{wrong}: {}", r.body);
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            assert_eq!(fields(&r), [("draft.messageId".into(), "not_found".into())]);
        }
    }
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1, "nothing was removed");

    // Sending it: the file goes along from the saved copy, and the draft is
    // removed once the copy in Sent is saved.
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({
                "idempotencyKey": "draft-send-1", "to": [{ "address": BEA }],
                "subject": SUBJECT_MARKER, "text": "A whole thought.",
                "draft": { "messageId": copy, "draftId": draft_id, "keptAttachments": [0] },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["sentCopy"]["draftRemoval"],
        "removed",
        "{}",
        r.body
    );
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    assert!(String::from_utf8_lossy(&sent[0].data).contains("plan.pdf"));
    let mut gone = false;
    for _ in 0..100 {
        if fakes.imap.uids(DRAFTS).is_empty() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the sent draft was removed");
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");

    // The same draft cannot be sent again from its saved copy.
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({
                "idempotencyKey": "draft-send-2", "to": [{ "address": BEA }],
                "text": "Again.", "draft": { "messageId": copy, "draftId": draft_id },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(fields(&r), [("draft.messageId".into(), "not_found".into())]);
    assert_eq!(fakes.smtp.messages().len(), 1, "nothing more was sent");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one hostile case after another
async fn hostile_input_is_refused_before_anything_is_stored() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let inbox = folder(&mut a, &account, "inbox").await;
    let page = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let message = a
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json()["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let cases = [
        (
            json!({ "draftId": "../../INBOX", "text": "x" }),
            "draftId",
            "invalid",
        ),
        (
            json!({ "draftId": "0123456789ABCDEF0123456789ABCDEF", "text": "x" }),
            "draftId",
            "invalid",
        ),
        (
            json!({ "subject": "a\r\nBcc: x@y.z", "text": "x" }),
            "subject",
            "invalid",
        ),
        (
            json!({ "to": [{ "address": "a@b\r\nX: y" }] }),
            "to[0].address",
            "invalid",
        ),
        (
            json!({ "from": { "address": BEA } }),
            "from.address",
            "not_allowed",
        ),
        (
            json!({ "keptAttachments": [0] }),
            "keptAttachments",
            "not_allowed",
        ),
        (
            json!({ "savedCopyId": "1", "keptAttachments": [1, 1] }),
            "keptAttachments[1]",
            "duplicate",
        ),
        (
            json!({ "forwardAttachments": [0] }),
            "forwardAttachments",
            "not_allowed",
        ),
        (json!({ "savedCopyId": "abc" }), "savedCopyId", "not_found"),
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
            "{body}: {}",
            r.body
        );
    }
    let r = a
        .get(&format!("/api/v1/mail/messages/{message}/draft"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Unknown fields are refused.
    let r = save(&mut a, &account, &json!({ "text": "x", "uid": 5 })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(fakes.imap.count("APPEND"), 0, "nothing was stored");
    assert_eq!(fakes.imap.count("UID STORE"), 0, "nothing was marked");

    // A message that is not a draft is not a saved copy: like a missing one.
    // With no files kept from it, the text is saved as a new copy, the
    // message is left alone, and both answers have the same shape.
    let foreign = save(
        &mut a,
        &account,
        &json!({ "savedCopyId": message, "text": "x" }),
    )
    .await;
    let absent = save(
        &mut a,
        &account,
        &json!({ "savedCopyId": "987654321", "text": "x" }),
    )
    .await;
    for r in [&foreign, &absent] {
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.json()["note"], "removed_elsewhere", "{}", r.body);
        assert_eq!(r.json()["oldCopy"], "none", "{}", r.body);
    }
    assert_eq!(fakes.imap.count("UID STORE"), 0, "nothing was marked");
    assert_eq!(fakes.imap.count("UID EXPUNGE"), 0, "nothing was removed");
    // With files kept from it: refused, nothing saved.
    let before = fakes.imap.count("APPEND");
    let r = save(
        &mut a,
        &account,
        &json!({ "savedCopyId": message, "keptAttachments": [0], "text": "x" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let got = fields(&r);
    assert!(
        got.contains(&("keptAttachments[0]".into(), "kept_file_missing".into())),
        "{}",
        r.body
    );
    assert!(
        got.contains(&("savedCopyId".into(), "not_found".into())),
        "{}",
        r.body
    );
    assert_eq!(fakes.imap.count("APPEND"), before, "nothing was stored");
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2, "the two new copies");

    // A full mailbox: told apart, nothing saved.
    fakes
        .imap
        .fail_next("APPEND", "NO [OVERQUOTA] Mailbox is full");
    let r = save(&mut a, &account, &json!({ "text": "x" })).await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE, "{}", r.body);
    assert_eq!(r.json()["code"], "mailbox_full");
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2, "nothing more was saved");

    // Choosing a folder: never Trash, and a folder is needed.
    let trash = folder(&mut a, &account, "trash").await;
    let url = format!("/api/v1/mail/accounts/{account}/drafts-folder");
    let r = a
        .post(&url, &json!({ "action": "choose", "folderId": trash }))
        .await;
    assert_eq!(
        fields(&r),
        [("folderId".into(), "not_allowed".into())],
        "{}",
        r.body
    );
    let r = a.post(&url, &json!({ "action": "choose" })).await;
    assert_eq!(
        fields(&r),
        [("folderId".into(), "required".into())],
        "{}",
        r.body
    );
    let r = a
        .post(
            &url,
            &json!({ "action": "choose", "folderId": "987654321" }),
        )
        .await;
    assert_eq!(
        fields(&r),
        [("folderId".into(), "not_found".into())],
        "{}",
        r.body
    );
    // Create with a Drafts folder in place makes nothing.
    let r = a.post(&url, &json!({ "action": "create" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["folder"]["role"], "drafts");
    assert_eq!(fakes.imap.count("CREATE"), 0, "no folder is made");
    // No folder with another special use holds drafts: the Inbox and Sent
    // are refused like Trash.
    let sent = folder(&mut a, &account, "sent").await;
    for id in [&inbox, &sent] {
        let r = a
            .post(&url, &json!({ "action": "choose", "folderId": id }))
            .await;
        assert_eq!(
            fields(&r),
            [("folderId".into(), "not_allowed".into())],
            "{}",
            r.body
        );
    }
    // Choosing a plain folder is remembered.
    fakes.imap.add_mailbox("Notes", None);
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let folders = a
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let notes = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "Notes")
        .unwrap_or_else(|| panic!("no Notes folder: {folders}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let choice = a
        .post(&url, &json!({ "action": "choose", "folderId": notes }))
        .await;
    assert_eq!(choice.status, StatusCode::OK, "{}", choice.body);
    assert_eq!(choice.json()["chosen"], true);
    assert_eq!(choice.json()["folder"]["id"], notes.as_str());
}

#[tokio::test]
async fn saves_are_rate_limited_per_person() {
    let mut policies = Policies::default();
    policies.mail_drafts.max = 2;
    let (fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let (mut a, account) = signed_in(&s).await;
    for _ in 0..2 {
        let r = save(&mut a, &account, &json!({ "text": "x" })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = save(&mut a, &account, &json!({ "text": "x" })).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.json()["code"], "rate_limited");
    // Counted before the account is looked at.
    let r = save(&mut a, "987654321", &json!({ "text": "x" })).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2);
}

/// Two sessions saving the same draft in turn (the review's H1): each save
/// removes only the copy it continued, so the newest text is never lost and
/// a save from an older copy removes nothing it did not continue.
#[tokio::test]
async fn two_sessions_saving_in_turn_never_lose_the_newest_text() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let (mut b, _) = signed_in(&s).await;
    let first = save(&mut a, &account, &json!({ "text": "one" })).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let draft_id = first.json()["draftId"].as_str().unwrap().to_owned();
    let one = first.json()["messageId"].as_str().unwrap().to_owned();

    // Both sessions opened copy one. A saves on from it.
    let r = save(
        &mut a,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "two from a" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["oldCopy"], "removed");
    let two = r.json()["messageId"].as_str().unwrap().to_owned();
    // B saves from the same, now gone, copy: kept as a newer copy, A's text
    // stays, and the answer names A's copy.
    let r = save(
        &mut b,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "two from b" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2, "both texts are kept");
    let note = r.json()["note"].clone();
    assert!(
        note == "newer_copy_elsewhere" || note == "removed_elsewhere",
        "{}",
        r.body
    );
    let b_copy = r.json()["messageId"].as_str().unwrap().to_owned();
    assert_ne!(b_copy, two);
    let opened = a.get(&format!("/api/v1/mail/messages/{two}/draft")).await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    assert!(opened.json()["text"]
        .as_str()
        .unwrap()
        .contains("two from a"));
    let opened = b
        .get(&format!("/api/v1/mail/messages/{b_copy}/draft"))
        .await;
    assert!(opened.json()["text"]
        .as_str()
        .unwrap()
        .contains("two from b"));
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
    assert_eq!(fakes.imap.count("UID EXPUNGE"), 1, "only copy one went");
}

/// A large draft saved again soon is told the real wait (`Retry-After`);
/// a save the person asked for is not held back.
#[tokio::test]
async fn a_large_draft_is_paced_with_the_real_wait() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let big = b64(&vec![b'x'; 5 * 1024 * 1024 + 1]);
    // A continuing draft names its id and the copy it replaces.
    let body = |draft: Option<(&str, &str)>, manual: bool| {
        let mut v = json!({
            "text": "big", "manual": manual,
            "attachments": [{ "filename": "big.bin",
                "contentType": "application/octet-stream", "contentBase64": big }],
        });
        if let Some((d, copy)) = draft {
            v["draftId"] = json!(d);
            v["savedCopyId"] = json!(copy);
        }
        v
    };
    let r = save(&mut a, &account, &body(None, false)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let draft_id = r.json()["draftId"].as_str().unwrap().to_owned();
    let first = r.json()["messageId"].as_str().unwrap().to_owned();
    let r = save(&mut a, &account, &body(Some((&draft_id, &first)), false)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_busy", "{}", r.body);
    let wait: u64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((100..=120).contains(&wait), "{wait}");
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1, "nothing more was saved");
    let r = save(&mut a, &account, &body(Some((&draft_id, &first)), true)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["draftId"], draft_id.as_str(), "{}", r.body);
    let second = r.json()["messageId"].as_str().unwrap().to_owned();
    assert_eq!(
        fakes.imap.uids(DRAFTS).len(),
        1,
        "the save replaced the copy"
    );
    // Saves by hand have a short pace of their own: a client that says
    // "manual" every time cannot upload the large draft continuously.
    let r = save(&mut a, &account, &body(Some((&draft_id, &second)), true)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_busy", "{}", r.body);
    let wait: u64 = r.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=10).contains(&wait), "{wait}");
    assert_eq!(r.json()["retryAfterSeconds"], wait, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1, "nothing more was saved");
}

/// A draft whose message was sent but whose Sent copy failed stays as the
/// person's copy of what was sent, and the Drafts list says so.
#[tokio::test]
async fn a_sent_draft_kept_for_a_failed_sent_copy_is_tagged_in_the_list() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let r = save(&mut a, &account, &json!({ "text": "sent soon" })).await;
    let copy = r.json()["messageId"].as_str().unwrap().to_owned();
    let draft_id = r.json()["draftId"].as_str().unwrap().to_owned();
    fakes.imap.fail_next("APPEND", "NO Sent is read-only");
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({
                "idempotencyKey": "draft-kept-1", "to": [{ "address": BEA }],
                "text": "sent soon", "draft": { "messageId": copy, "draftId": draft_id },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["sentCopy"]["status"], "failed", "{}", r.body);
    assert_eq!(
        r.json()["sentCopy"]["draftRemoval"],
        "kept_here",
        "{}",
        r.body
    );
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1, "the draft stays");
    let drafts = folder(&mut a, &account, "drafts").await;
    let page = a
        .get(&format!("/api/v1/mail/folders/{drafts}/conversations"))
        .await
        .json();
    assert_eq!(page["items"][0]["draft"]["sent"], "kept_here", "{page}");
}

/// Round two: after a save found the draft changed elsewhere, keeping one
/// copy moves the other to Trash (never removed), Undo moves it back, and a
/// copy that changed again is refused with the newest copy named.
#[tokio::test]
async fn keeping_one_copy_moves_the_other_to_trash_and_undo_brings_it_back() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let (mut b, _) = signed_in(&s).await;
    let first = save(&mut a, &account, &json!({ "text": "one" })).await;
    let draft_id = first.json()["draftId"].as_str().unwrap().to_owned();
    let one = first.json()["messageId"].as_str().unwrap().to_owned();
    let r = save(
        &mut a,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "two from a" }),
    )
    .await;
    let two = r.json()["messageId"].as_str().unwrap().to_owned();
    let r = save(
        &mut b,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "two from b" }),
    )
    .await;
    assert_eq!(r.json()["note"], "newer_copy_elsewhere", "{}", r.body);
    assert_eq!(r.json()["otherCopyId"], two.as_str(), "{}", r.body);
    let mine = r.json()["messageId"].as_str().unwrap().to_owned();
    let my_draft = r.json()["draftId"].as_str().unwrap().to_owned();
    let choose = format!("/api/v1/mail/messages/{mine}/draft/choose");
    let body = |keep: &str| json!({ "draftId": my_draft, "otherCopyId": two, "keep": keep });

    // A bad draft id, and the copy named as its own other copy: refused.
    let r = b
        .post(
            &choose,
            &json!({ "draftId": "nope", "otherCopyId": two, "keep": "mine" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(fields(&r), vec![("draftId".into(), "invalid".into())]);
    let r = b
        .post(
            &choose,
            &json!({ "draftId": my_draft, "otherCopyId": mine, "keep": "mine" }),
        )
        .await;
    assert_eq!(fields(&r), vec![("otherCopyId".into(), "invalid".into())]);
    let r = b
        .post(
            &choose,
            &json!({ "draftId": my_draft, "otherCopyId": two, "keep": "both" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2, "nothing was moved");

    // Keep My Copy.
    let r = b.post(&choose, &body("mine")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let chosen = r.json();
    assert_eq!(chosen["outcome"], "done", "{chosen}");
    assert_eq!(chosen["keptId"], mine.as_str());
    assert_eq!(chosen["trashed"][0]["messageId"], two.as_str());
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 1);
    assert_eq!(fakes.imap.uids("Trash").len(), 1, "in Trash, not removed");
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
    // Nothing of the drafts' content in the answer.
    assert!(!r.body.contains("two from"), "{}", r.body);

    // Undo: the copy moves back from Trash.
    let in_trash = chosen["trashed"][0]["trashMessageId"]
        .as_str()
        .unwrap()
        .to_owned();
    let trash = chosen["trashFolderId"].as_str().unwrap();
    let r = b
        .post(
            &format!("/api/v1/mail/folders/{trash}/move"),
            &json!({ "messageIds": [in_trash], "targetFolderId": chosen["draftsFolderId"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 2, "both are back");
    assert_eq!(fakes.imap.uids("Trash"), Vec::<u32>::new());
}

#[tokio::test]
async fn a_choice_over_a_copy_changed_again_is_refused() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let (mut b, _) = signed_in(&s).await;
    let first = save(&mut a, &account, &json!({ "text": "one" })).await;
    let draft_id = first.json()["draftId"].as_str().unwrap().to_owned();
    let one = first.json()["messageId"].as_str().unwrap().to_owned();
    let r = save(
        &mut a,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "two" }),
    )
    .await;
    let two = r.json()["messageId"].as_str().unwrap().to_owned();
    let r = save(
        &mut b,
        &account,
        &json!({ "draftId": draft_id, "savedCopyId": one, "text": "mine" }),
    )
    .await;
    let mine = r.json()["messageId"].as_str().unwrap().to_owned();
    let my_draft = r.json()["draftId"].as_str().unwrap().to_owned();
    // Another device saves on while B compares.
    fakes.imap.add_raw_message(
        DRAFTS,
        format!(
            "Message-ID: <device-three@example.org>\r\nX-WeMailIt-Draft-Id: {draft_id}\r\n\
             X-WeMailIt-Draft-Rev: 3\r\nSubject: Plans\r\n\r\nthree\r\n"
        )
        .as_bytes(),
    );
    let choose = format!("/api/v1/mail/messages/{mine}/draft/choose");
    let r = b
        .post(
            &choose,
            &json!({ "draftId": my_draft, "otherCopyId": two, "keep": "mine" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "changed_again", "{}", r.body);
    let three = r.json()["otherCopyId"].as_str().unwrap().to_owned();
    assert_ne!(three, two);
    let opened = b.get(&format!("/api/v1/mail/messages/{three}/draft")).await;
    assert!(opened.json()["text"].as_str().unwrap().contains("three"));
    assert_eq!(r.json()["trashed"], json!([]));
    assert_eq!(fakes.imap.uids(DRAFTS).len(), 3, "nothing was moved");
    assert_eq!(fakes.imap.uids("Trash"), Vec::<u32>::new());
    // Compared anew: the choice goes through.
    let r = b
        .post(
            &choose,
            &json!({ "draftId": my_draft, "otherCopyId": three, "keep": "other" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "done", "{}", r.body);
    assert_eq!(r.json()["keptId"], three.as_str());
    let uids = fakes.imap.uids(DRAFTS);
    assert_eq!(uids.len(), 1, "only the copy kept is left: {uids:?}");
    assert_eq!(fakes.imap.uids("Trash").len(), 2, "mine and two");
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
}

/// Save To Sent: the message as it was sent goes to Sent, then the draft
/// leaves Drafts; a repeat with the same key answers the first outcome.
#[tokio::test]
async fn save_to_sent_saves_the_copy_then_removes_the_draft() {
    let (fakes, s) = mailfake::start_sending().await;
    let (mut a, account) = signed_in(&s).await;
    let r = save(&mut a, &account, &json!({ "text": "sent soon" })).await;
    let copy = r.json()["messageId"].as_str().unwrap().to_owned();
    let draft_id = r.json()["draftId"].as_str().unwrap().to_owned();
    // Not sent yet: nothing to save.
    let url = format!("/api/v1/mail/messages/{copy}/draft/save-to-sent");
    let r = a.post(&url, &json!({ "idempotencyKey": "sts-0" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_action_refused", "{}", r.body);
    fakes.imap.fail_next("APPEND", "NO Sent is read-only");
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({
                "idempotencyKey": "draft-kept-2", "to": [{ "address": BEA }],
                "text": "sent soon", "draft": { "messageId": copy, "draftId": draft_id },
            }),
        )
        .await;
    assert_eq!(
        r.json()["sentCopy"]["draftRemoval"],
        "kept_here",
        "{}",
        r.body
    );
    let drafts = folder(&mut a, &account, "drafts").await;
    let page = a
        .get(&format!("/api/v1/mail/folders/{drafts}/conversations"))
        .await
        .json();
    assert_eq!(page["items"][0]["draft"]["sentCopyMissing"], true, "{page}");
    // A bad key is refused before anything is done.
    let r = a
        .post(&url, &json!({ "idempotencyKey": "no spaces" }))
        .await;
    assert_eq!(
        fields(&r),
        vec![("idempotencyKey".into(), "invalid".into())]
    );

    let r = a.post(&url, &json!({ "idempotencyKey": "sts-1" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["draft"], "removed", "{}", r.body);
    assert_eq!(r.json()["alreadySaved"], false);
    assert_eq!(r.json()["replayed"], false);
    assert_eq!(fakes.imap.uids("Sent").len(), 1);
    assert_eq!(fakes.imap.uids(DRAFTS), Vec::<u32>::new());
    assert_eq!(fakes.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
    // The retry of a lost answer: the same outcome, no second copy.
    let again = a.post(&url, &json!({ "idempotencyKey": "sts-1" })).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.json()["replayed"], true, "{}", again.body);
    assert_eq!(again.json()["sentFolderId"], r.json()["sentFolderId"]);
    assert_eq!(fakes.imap.uids("Sent").len(), 1, "never two copies");
}

/// Opening drafts and listing the Drafts folder have a window of their own,
/// so reading never uses up the saves.
#[tokio::test]
async fn draft_reads_have_a_window_of_their_own() {
    let mut policies = Policies::default();
    policies.mail_drafts.max = 2;
    policies.mail_drafts_read.max = 2;
    let (_fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let (mut a, account) = signed_in(&s).await;
    let url = format!("/api/v1/mail/accounts/{account}/drafts-folder");
    for _ in 0..2 {
        let r = a.get(&url).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = a.get(&url).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    let r = a.get("/api/v1/mail/messages/987654321/draft").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    // The saves are untouched.
    for _ in 0..2 {
        let r = save(&mut a, &account, &json!({ "text": "x" })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}
