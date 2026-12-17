//! The mail action routes (flags and move) against the engine's fake IMAP server
//! over TLS (see `common/mailfake.rs`). The engine's own tests cover the IMAP
//! side in depth; these cover the HTTP contract.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeSmtpOptions;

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

/// The person's folders by role (`inbox`, `trash`, ...).
async fn folder(c: &mut Client<'_>, role: &str) -> String {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap();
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

/// The first conversation of a folder and its first message.
async fn first_message(c: &mut Client<'_>, folder: &str) -> Option<(String, String)> {
    let page = c
        .get(&format!("/api/v1/mail/folders/{folder}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str()?.to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
    Some((conversation, message))
}

fn flags_path(folder: &str) -> String {
    format!("/api/v1/mail/folders/{folder}/flags")
}

fn move_path(folder: &str) -> String {
    format!("/api/v1/mail/folders/{folder}/move")
}

fn field_error(r: &common::Res) -> (String, String) {
    let body: Value = r.json();
    (
        body["fields"][0]["field"].as_str().unwrap_or("").to_owned(),
        body["fields"][0]["code"].as_str().unwrap_or("").to_owned(),
    )
}

#[tokio::test]
async fn flags_change_on_the_server_and_in_the_stored_copy() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (conversation, message) = first_message(&mut c, &inbox).await.unwrap();
    let uid = fake.uids("INBOX")[0];

    let r = c
        .post(
            &flags_path(&inbox),
            &json!({ "messageIds": [message], "seen": true, "flagged": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!(report["folderId"], inbox.as_str());
    assert_eq!(report["done"], 1);
    assert_eq!(report["failed"], 0);
    assert_eq!(report["results"][0]["messageId"], message.as_str());
    assert_eq!(report["results"][0]["outcome"], "done");
    let flags = fake.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|f| f == "\\Seen"), "{flags:?}");
    assert!(flags.iter().any(|f| f == "\\Flagged"), "{flags:?}");
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    assert_eq!(conv["messages"][0]["flags"]["seen"], true, "{conv}");
    assert_eq!(conv["messages"][0]["flags"]["flagged"], true, "{conv}");

    // By conversation, unread again; the flag is left alone.
    let r = c
        .post(
            &flags_path(&inbox),
            &json!({ "conversationIds": [conversation], "seen": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let flags = fake.flags("INBOX", uid).unwrap();
    assert!(!flags.iter().any(|f| f == "\\Seen"), "{flags:?}");
    assert!(flags.iter().any(|f| f == "\\Flagged"), "{flags:?}");

    // The limit is published.
    let limits = c.get("/api/v1/mail/limits").await.json();
    assert_eq!(limits["maxActionMessages"], 1000, "{limits}");
}

#[tokio::test]
async fn delete_moves_to_trash_and_never_deletes_permanently() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let trash = folder(&mut c, "trash").await;
    let (conversation, message) = first_message(&mut c, &inbox).await.unwrap();

    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    assert_eq!(report["targetFolderId"], trash.as_str(), "{report}");
    assert_eq!(report["done"], 1, "{report}");
    assert_eq!(report["results"][0]["outcome"], "done");
    let moved = report["results"][0]["movedToMessageId"]
        .as_str()
        .expect("the server reported the new UID")
        .to_owned();
    assert_eq!(fake.uids("INBOX"), Vec::<u32>::new());
    assert_eq!(fake.uids("Trash").len(), 1);

    // Gone from the Inbox, in Trash at once (before the next sync).
    let r = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert!(first_message(&mut c, &inbox).await.is_none());
    let (_, in_trash) = first_message(&mut c, &trash).await.unwrap();
    assert_eq!(in_trash, moved);
    // The old id is now "not found" for a second request.
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Deleting from Trash is refused: nothing is deleted permanently.
    let r = c
        .post(
            &move_path(&trash),
            &json!({ "messageIds": [moved], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(field_error(&r).0, "target");
    assert!(r.body.contains("permanently"), "{}", r.body);
    assert_eq!(fake.uids("Trash").len(), 1);

    // Back to the Inbox; a sync afterwards adds no duplicate.
    let r = c
        .post(
            &move_path(&trash),
            &json!({ "messageIds": [moved], "target": "inbox" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.uids("INBOX").len(), 1);
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/folders/{inbox}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
}

#[tokio::test]
async fn archive_needs_an_archive_folder() {
    // The shared fake's "Archive" has no `\Archive` attribute: no Archive role.
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "archive" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    assert_eq!(field_error(&r).0, "target");
    assert_eq!(fake.uids("INBOX").len(), 1);

    // With one, the message is archived.
    fake.add_mailbox("Archived", Some("\\Archive"));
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
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "archive" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.uids("Archived").len(), 1);
    assert_eq!(fake.uids("INBOX"), Vec::<u32>::new());
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one table of refused requests
async fn requests_are_validated_before_the_mail_server_is_contacted() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let trash = folder(&mut c, "trash").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();

    let invalid_body = [
        (
            flags_path(&inbox),
            json!({ "messageIds": [message], "seen": true, "x": 1 }),
        ),
        (
            move_path(&inbox),
            json!({ "messageIds": [message], "target": "trash", "x": 1 }),
        ),
        (
            move_path(&inbox),
            json!({ "messageIds": [message], "target": "outbox" }),
        ),
        (
            flags_path(&inbox),
            json!({ "messageIds": [message], "seen": "yes" }),
        ),
    ];
    for (path, body) in &invalid_body {
        let r = c.post(path, body).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::BAD_REQUEST, "invalid_body"),
            "{body}: {}",
            r.body
        );
    }

    let many: Vec<String> = (1..=1001).map(|n| n.to_string()).collect();
    let invalid = [
        (
            flags_path(&inbox),
            json!({ "seen": true }),
            "messageIds",
            "required",
        ),
        (
            flags_path(&inbox),
            json!({ "messageIds": [message] }),
            "seen",
            "required",
        ),
        (
            move_path(&inbox),
            json!({ "messageIds": [message] }),
            "target",
            "required",
        ),
        (
            move_path(&inbox),
            json!({ "messageIds": [message], "target": "trash", "targetFolderId": trash }),
            "target",
            "required",
        ),
        (
            flags_path(&inbox),
            json!({ "messageIds": many, "seen": true }),
            "messageIds",
            "too_many",
        ),
        (
            move_path(&inbox),
            json!({ "messageIds": [message], "targetFolderId": inbox }),
            "target",
            "invalid",
        ),
    ];
    for (path, body, field, code) in &invalid {
        let r = c.post(path, body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert_eq!(r.code(), "validation_failed", "{body}");
        assert_eq!(
            field_error(&r),
            ((*field).to_owned(), (*code).to_owned()),
            "{body}"
        );
    }

    // A message that is not in the folder, or a malformed id: not found.
    for id in ["987654321", "abc"] {
        let r = c
            .post(
                &flags_path(&inbox),
                &json!({ "messageIds": [id], "seen": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    }
    let r = c
        .post(
            &flags_path(&trash),
            &json!({ "messageIds": [message], "seen": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Not JSON.
    let r = c
        .send(
            Method::POST,
            &flags_path(&inbox),
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);

    assert!(!fake.received("STORE") && !fake.received("MOVE") && !fake.received("COPY"));
}

/// The sign-in may answer before the mailbox is added (on a loaded machine it
/// waits for that at most `auto_add_wait`, here not at all): the helpers wait
/// for the account and sync it, so the tests never go on with an account that
/// is not there yet or not synced ("no inbox folder: []" before).
#[tokio::test]
async fn the_helpers_wait_for_a_mailbox_added_after_the_sign_in_answered() {
    let (_fake, s) = mailfake::start_with_mail(|mut o| {
        o.auto_add_wait = std::time::Duration::ZERO;
        o
    })
    .await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    assert!(first_message(&mut c, &inbox).await.is_some());
}

#[tokio::test]
async fn refusals_by_the_mail_server_are_reported() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();
    fake.fail_next("UID MOVE", "NO [NOPERM] Not for you");
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "trash" }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "mail_action_refused"),
        "{}",
        r.body
    );
    assert!(
        !r.body.contains("Not for you"),
        "the server's text is not shown"
    );
    assert_eq!(fake.uids("INBOX").len(), 1);
    // The stored copy is unchanged.
    assert!(first_message(&mut c, &inbox).await.is_some());
}

#[tokio::test]
async fn actions_are_rate_limited_per_person() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_action.max = 2;
    let (_fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();
    for seen in [true, false] {
        let r = c
            .post(
                &flags_path(&inbox),
                &json!({ "messageIds": [message], "seen": seen }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = c
        .post(
            &flags_path(&inbox),
            &json!({ "messageIds": [message], "seen": true }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
}

/// Requests that only probe (unknown folder ids, malformed bodies) count against
/// the same limit as real changes: they are counted before the folder or the
/// body is looked at.
#[tokio::test]
async fn probing_requests_count_against_the_action_limit() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_action.max = 3;
    let (_fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();
    // An unknown folder id, a malformed one, and a body that is not valid.
    let r = c
        .post(
            &flags_path("999999"),
            &json!({ "messageIds": [message], "seen": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c
        .post(&move_path("not-an-id"), &json!({ "messageIds": [message] }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c
        .post(&flags_path(&inbox), &json!({ "unknownField": true }))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // The limit is used up: a real change is refused now.
    let r = c
        .post(
            &flags_path(&inbox),
            &json!({ "messageIds": [message], "seen": true }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
}

/// Undo of a flag change: the answer tells what each message was before.
#[tokio::test]
async fn flag_changes_report_what_each_message_was_before() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = folder(&mut c, "inbox").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();
    let set = |seen: Option<bool>, flagged: Option<bool>| {
        let mut body = json!({ "messageIds": [message.clone()] });
        if let Some(v) = seen {
            body["seen"] = json!(v);
        }
        if let Some(v) = flagged {
            body["flagged"] = json!(v);
        }
        body
    };
    let r = c
        .post(&flags_path(&inbox), &set(Some(false), Some(false)))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = c.post(&flags_path(&inbox), &set(Some(true), None)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let result = &r.json()["results"][0];
    assert_eq!(result["wasSeen"], false, "{result}");
    assert_eq!(result["wasFlagged"], false, "{result}");

    let r = c.post(&flags_path(&inbox), &set(None, Some(true))).await;
    let result = &r.json()["results"][0];
    assert_eq!(result["wasSeen"], true, "{result}");
    assert_eq!(result["wasFlagged"], false, "{result}");

    // Already flagged: still reported as it was.
    let r = c.post(&flags_path(&inbox), &set(None, Some(true))).await;
    let result = &r.json()["results"][0];
    assert_eq!(result["outcome"], "done", "{result}");
    assert_eq!(result["wasFlagged"], true, "{result}");
}

/// Undo of a move is a move back from where the messages went, by the ids
/// the answer reported; moves report no earlier flags.
#[tokio::test]
async fn a_move_is_undone_by_moving_the_reported_ids_back() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    fake.add_mailbox("Junk", Some("\\Junk"));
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
    let inbox = folder(&mut c, "inbox").await;
    let trash = folder(&mut c, "trash").await;
    let junk = folder(&mut c, "junk").await;
    let (_, message) = first_message(&mut c, &inbox).await.unwrap();

    let moved_to = |r: &common::Res| {
        let report = r.json();
        assert!(report["results"][0].get("wasSeen").is_none(), "{report}");
        assert!(report["results"][0].get("wasFlagged").is_none(), "{report}");
        report["results"][0]["movedToMessageId"]
            .as_str()
            .unwrap_or_else(|| panic!("no new id: {report}"))
            .to_owned()
    };

    // Delete, then Undo: out of Trash to the Inbox, by folder id.
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [message], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let in_trash = moved_to(&r);
    let r = c
        .post(
            &move_path(&trash),
            &json!({ "messageIds": [in_trash], "targetFolderId": inbox }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let back = moved_to(&r);
    assert_eq!(fake.uids("INBOX").len(), 1);
    assert_eq!(fake.uids("Trash").len(), 0);
    // The id in Trash is gone: a second Undo is "not found", nothing moves.
    let r = c
        .post(
            &move_path(&trash),
            &json!({ "messageIds": [in_trash], "targetFolderId": inbox }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fake.uids("INBOX").len(), 1);

    // Junk, then Undo: back out of Junk, marked not junk on the way.
    let r = c
        .post(
            &move_path(&inbox),
            &json!({ "messageIds": [back], "target": "junk" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let in_junk = moved_to(&r);
    let junk_uid = fake.uids("Junk")[0];
    let flags = fake.flags("Junk", junk_uid).unwrap();
    assert!(flags.iter().any(|f| f == "$Junk"), "{flags:?}");
    let r = c
        .post(
            &move_path(&junk),
            &json!({ "messageIds": [in_junk], "targetFolderId": inbox }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(fake.uids("Junk").len(), 0);
    let uid = fake.uids("INBOX")[0];
    let flags = fake.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|f| f == "$NotJunk"), "{flags:?}");
    assert!(!flags.iter().any(|f| f == "$Junk"), "{flags:?}");
}
