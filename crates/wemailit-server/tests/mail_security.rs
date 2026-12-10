//! Regression tests for the security review of the multi-user mail path: who a
//! Mailbox Login session may read, what counts as a guess, reserved throttles,
//! limits on checks and on people created, and stored-password deletion races.
//! Against the engine's fake IMAP server over TLS (see `common/mailfake.rs`).

mod common;

use std::collections::HashMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeSmtp, FakeSmtpOptions};
use wemailit_core::TestHooks;
use wemailit_server::api::{routes, Access};
use wemailit_server::mail::MailOptions;
use wemailit_server::throttle::Policies;

/// The password an attacker set for Bea on a mail server they control.
const ATTACKER_PASSWORD: &str = "Attacker-Chosen-Password-77";

/// Signs in with Mailbox Login and syncs every account; returns the client.
async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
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
    c
}

/// Account, INBOX folder, first conversation and its first message.
async fn ids_of(c: &mut Client<'_>) -> HashMap<&'static str, String> {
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
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
    HashMap::from([
        ("accountId", account),
        ("folderId", inbox),
        ("conversationId", conversation),
        ("messageId", message),
        ("index", "0".to_owned()),
        // Sent-copy outcomes: tests that send replace it with a key they used.
        ("idempotencyKey", "no-such-send".to_owned()),
        // These servers have no contacts service: the first id a contact
        // would get (tests/contacts.rs covers real contacts of others).
        ("contactId", "1".to_owned()),
        ("bookId", "1".to_owned()),
        ("calendarId", "1".to_owned()),
        ("eventId", "1".to_owned()),
        // The first trusted sender's id (tests/pictures.rs covers real ones).
        ("senderId", "1".to_owned()),
        // Lists, their undo and calendar transfers (merged from
        // claude/next-wave): the first ids they would get.
        ("listId", "1".to_owned()),
        ("changeId", "1".to_owned()),
        ("transferId", "1".to_owned()),
        ("mergeId", "1".to_owned()),
        // A calendar file read for an import: a token no one has.
        ("token", "0123456789abcdef0123456789abcdef".to_owned()),
        // A tag id no one has (other_peoples_tags_are_not_found covers real
        // tags of another person).
        ("tagId", "AAAAAAAAAAAAAAAA".to_owned()),
        // The first saved search's id (other_peoples_saved_searches_are_not_found
        // covers real saved searches of another person).
        ("savedSearchId", "1".to_owned()),
        // Signatures, templates and template files: the first ids they would
        // get (tests/signatures.rs covers real ones of another person).
        ("signatureId", "1".to_owned()),
        ("templateId", "1".to_owned()),
        ("fileId", "1".to_owned()),
        // Scheduled messages and snoozes: the first ids they would get
        // (tests/later.rs covers real ones of another person).
        ("scheduledId", "1".to_owned()),
        ("snoozeId", "1".to_owned()),
    ])
}

/// The first message of the caller's own Inbox, when it has an account and one.
async fn own_message(c: &mut Client<'_>) -> Option<String> {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str()?.to_owned();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders.as_array()?.iter().find(|f| f["role"] == "inbox")?["id"]
        .as_str()?
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str()?.to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    conv["messages"][0]["id"].as_str().map(str::to_owned)
}

fn fill(path: &str, ids: &HashMap<&'static str, String>) -> String {
    let mut out = String::from("/api/v1");
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').unwrap() + open;
        out.push_str(&ids[&rest[open + 1..close]]);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A saved search's query made from one's own ids and another person's.
type SavedQueryOf = fn(&HashMap<&'static str, String>, &HashMap<&'static str, String>) -> Value;

/// The body a mail action route needs (its ids travel in the body): a change of
/// `ids["messageId"]` (and its conversation) in the folder of the path; for
/// the contacts changes, a valid one (naming `ids["bookId"]` for a copy), so
/// that only the ids can be what is refused.
#[allow(clippy::too_many_lines)]
fn action_body(method: &Method, path: &str, ids: &HashMap<&'static str, String>) -> Option<Value> {
    if *method == Method::GET {
        return None;
    }
    let fields = json!({ "given": "Eve", "family": "Spy",
        "emails": [{ "label": { "kind": "work" }, "value": "eve@example.net" }] });
    if path.ends_with("/{bookId}/contacts") {
        return Some(json!({ "fields": fields }));
    }
    if path == "/mail/contacts/{contactId}" {
        return Some(json!({ "revision": "\"1\"", "base": fields, "fields": fields }));
    }
    if path.ends_with("/{contactId}/copy") {
        return Some(json!({ "bookId": ids["bookId"] }));
    }
    // The calendar changes: a valid event, change or delete.
    let event = json!({ "summary": "Spy", "startDate": "2026-12-01", "startTime": "09:00",
        "endDate": "2026-12-01", "endTime": "10:00", "startZone": "UTC", "endZone": "UTC" });
    if path == "/mail/calendars/{calendarId}/events" {
        return Some(json!({ "fields": event }));
    }
    if path == "/mail/calendars/events/{eventId}" {
        return Some(json!({ "revision": "\"1\"", "base": event, "fields": event }));
    }
    // The Scheduling Assistant's busy times: a valid question.
    if path == "/mail/calendars/{calendarId}/free-busy" {
        return Some(json!({ "people": ["lee@example.org"], "from": 0, "to": 3600 }));
    }
    if path == "/mail/calendars/events/{eventId}/delete" {
        return Some(json!({ "revision": "\"1\"", "series": true }));
    }
    if path == "/mail/calendars/events/{eventId}/transfer" {
        return Some(
            json!({ "calendarId": ids["calendarId"], "mode": "move", "revision": "\"1\"" }),
        );
    }
    if path == "/mail/calendars/transfers/{transferId}" {
        return Some(json!({ "choice": "keep_both" }));
    }
    // Subscriptions and imports: valid ones (a subscription to an address
    // never fetched: the account is checked first). These sweeps prove a
    // session kind or an account is refused before any id is looked up;
    // another person's real subscription on the four subscription routes is
    // tried in tests/mail.rs (other_peoples_ids_are_not_found_on_every_mail_route),
    // tests/calendar_subscribe.rs and the engine's
    // dav/calendar_subscribe_tests.rs and owner_tests.rs.
    if path == "/mail/accounts/{accountId}/calendars/subscriptions" {
        return Some(json!({ "address": "https://calendar.example.net/holidays.ics" }));
    }
    if path == "/mail/calendars/{calendarId}/subscription" && *method == Method::PUT {
        return Some(json!({ "name": "Spy", "refresh": "weekly" }));
    }
    if path == "/mail/calendars/imports/{token}/preview" {
        return Some(json!({ "calendarId": ids["calendarId"] }));
    }
    if path == "/mail/calendars/imports/{token}/events" {
        return Some(json!({ "calendarId": ids["calendarId"], "uids": ["x"] }));
    }
    // Export As Calendar File: valid dates, so only the calendar can be what
    // is refused.
    if path == "/mail/calendars/{calendarId}/export" {
        return Some(json!({ "from": "2026-01-01", "to": "2026-12-31", "timeZone": "UTC" }));
    }
    // The meeting answers and invitation actions: valid ones.
    // Answer As chosen (review M1): it never gets past the session or the ids.
    if path == "/mail/calendars/events/{eventId}/answer" {
        return Some(json!({ "answer": "accepted", "revision": "\"1\"", "answerAsSelf": true }));
    }
    if path == "/mail/messages/{messageId}/invitation/answer" {
        return Some(json!({ "answer": "accepted", "revision": "\"1\"", "answerAsSelf": true }));
    }
    if path == "/mail/messages/{messageId}/invitation/add" {
        return Some(json!({ "calendarId": ids["calendarId"] }));
    }
    if path.starts_with("/mail/messages/{messageId}/invitation/") {
        return Some(json!({ "revision": "\"1\"" }));
    }
    // Drafts: choosing a folder, and a save continuing a saved copy.
    if path == "/mail/accounts/{accountId}/drafts-folder" {
        return Some(json!({ "action": "choose", "folderId": ids["folderId"] }));
    }
    if path == "/mail/accounts/{accountId}/drafts" {
        return Some(json!({ "savedCopyId": ids["messageId"], "text": "Spy" }));
    }
    // Drafts, round two: keeping a copy (the other one named by the same
    // message), Save To Sent.
    if path == "/mail/messages/{messageId}/draft/choose" {
        return Some(json!({ "draftId": "0123456789abcdef0123456789abcdef",
            "otherCopyId": ids["messageId"], "keep": "mine" }));
    }
    if path == "/mail/messages/{messageId}/draft/save-to-sent" {
        return Some(json!({ "idempotencyKey": "spy-1" }));
    }
    if let Some(body) = tag_body(path) {
        return Some(body);
    }
    if let Some(body) = later_body(path, ids) {
        return Some(body);
    }
    // Search On The Mail Server and saved searches: valid ones.
    match path {
        "/mail/search/server" => {
            return Some(json!({ "accountId": ids["accountId"], "q": "Private" }));
        }
        "/mail/search/server/open" => {
            return Some(json!({ "folderId": ids["folderId"], "uidvalidity": 1, "uid": 1 }));
        }
        "/mail/saved-searches" => {
            return Some(json!({ "name": "Spy", "query": { "text": "private" } }));
        }
        "/mail/saved-searches/{savedSearchId}" => return Some(json!({ "name": "Spy" })),
        _ => {}
    }
    let mut body = json!({
        "messageIds": [ids["messageId"]],
        "conversationIds": [ids["conversationId"]],
    });
    if path.ends_with("/flags") {
        body["seen"] = json!(true);
    } else if path == "/mail/folders/{folderId}/tags" {
        body["tagId"] = json!(ids["tagId"]);
        body["add"] = json!(true);
    } else if path.ends_with("/move") {
        body["target"] = json!("trash");
    } else if path == "/mail/folders/{folderId}/snooze" {
        body["wakeAt"] = json!(LATER);
    } else {
        return None;
    }
    Some(body)
}

/// An hour past 1 January 2100: a time far ahead (the ids are refused first).
const LATER: i64 = 4_102_448_400;

/// Send Later and Snooze: valid bodies (the time aside: never reached), so
/// only the session or the ids can be what is refused. The snooze itself is
/// built with the other message changes in [`action_body`].
fn later_body(path: &str, ids: &HashMap<&'static str, String>) -> Option<Value> {
    match path {
        "/mail/accounts/{accountId}/scheduled" => Some(json!({
            "draft": { "to": [{ "address": "eve@example.net" }], "text": "Spy" },
            "sendAt": LATER, "timeZone": "UTC" })),
        "/mail/scheduled/{scheduledId}/time" => Some(json!({ "sendAt": LATER })),
        "/mail/snoozed/{snoozeId}/time" => Some(json!({ "wakeAt": LATER })),
        "/mail/accounts/{accountId}/snoozed-folder" => Some(json!({ "folderId": ids["folderId"] })),
        _ => None,
    }
}

/// Tags: a valid change of the person's tag list (the tag put on messages is
/// built with the other message changes in [`action_body`]).
fn tag_body(path: &str) -> Option<Value> {
    match path {
        "/mail/tags" => Some(json!({ "name": "Spy" })),
        "/mail/tags/adopt" => Some(json!({ "keyword": "spy" })),
        "/mail/tags/{tagId}" => Some(json!({ "name": "Spy", "color": "pink" })),
        // Signatures and templates: valid ones, so only the session or the
        // id can be what is refused.
        "/mail/signatures" | "/mail/signatures/{signatureId}" => {
            Some(json!({ "name": "Spy", "format": "rich", "body": "<p>Spy</p>" }))
        }
        "/mail/signature-defaults" => Some(json!({ "accountId": "1", "newMessages": null })),
        "/mail/signature-settings" => Some(json!({ "dashLine": false })),
        "/mail/templates" | "/mail/templates/{templateId}" => {
            Some(json!({ "name": "Spy", "html": "<p>Spy</p>" }))
        }
        _ => None,
    }
}

/// Every mail route that takes an id (reading, syncing, sending, Sent-copy
/// outcomes, changing flags, moving, changing contacts and events) answers 404
/// for `ids`, with exactly the body of an id that does not exist; so do the
/// routes with ids in the body, and search.
async fn none_reachable(c: &mut Client<'_>, s: &TestServer, ids: &HashMap<&'static str, String>) {
    path_ids_not_found(c, s, ids).await;
    body_ids_not_found(c, ids).await;
    search_finds_none(c, ids).await;
}

/// The routes with an id in the path, in the route list's order.
async fn path_ids_not_found(
    c: &mut Client<'_>,
    s: &TestServer,
    ids: &HashMap<&'static str, String>,
) {
    let (_, table) = routes(&s.state);
    let missing: HashMap<&'static str, String> =
        ids.keys().map(|k| (*k, "987654321".to_owned())).collect();
    let mut checked = 0;
    for r in table
        .iter()
        .filter(|r| r.access == Access::Mail && r.path.contains('{'))
    {
        let res = c
            .send(
                r.method.clone(),
                &fill(r.path, ids),
                action_body(&r.method, r.path, ids).as_ref(),
                &[],
            )
            .await;
        assert_eq!(
            res.status,
            StatusCode::NOT_FOUND,
            "{} {}: {}",
            r.method,
            r.path,
            res.body
        );
        let absent = c
            .send(
                r.method.clone(),
                &fill(r.path, &missing),
                action_body(&r.method, r.path, ids).as_ref(),
                &[],
            )
            .await;
        assert_eq!(res.body, absent.body, "{} {}", r.method, r.path);
        checked += 1;
    }
    assert!(checked > 0);
}

/// The routes with ids in the body.
#[allow(clippy::too_many_lines)] // one case per route that names ids in its body
async fn body_ids_not_found(c: &mut Client<'_>, ids: &HashMap<&'static str, String>) {
    // The contacts routes with ids in the body (deleting, restoring and
    // exporting contacts, contacts and lists as recipients) are "not found" for these ids like for ids that do
    // not exist, and Recently Deleted shows none of them.
    for (path, key, field) in [
        ("/api/v1/mail/contacts/delete", "contactId", "ids"),
        ("/api/v1/mail/contacts/deleted/restore", "contactId", "ids"),
        ("/api/v1/mail/contacts/export", "contactId", "ids"),
        ("/api/v1/mail/contacts/export", "bookId", "bookId"),
        ("/api/v1/mail/contacts/recipients", "contactId", "ids"),
    ] {
        let at = |id: &str| {
            if field == "ids" {
                json!({ "ids": [id] })
            } else {
                json!({ field: id })
            }
        };
        let foreign = c.post(path, &at(&ids[key])).await;
        let absent = c.post(path, &at("987654321")).await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{path} {key}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path} {key}");
    }
    let deleted = c.get("/api/v1/mail/contacts/deleted").await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(deleted.json()["items"], json!([]));

    // The calendar routes with ids in the body (a reminder's event, a
    // deleted event's copy) likewise.
    for (path, body) in [
        (
            "/api/v1/mail/calendars/reminders/state",
            json!({ "eventId": ids["eventId"], "occurrence": 0, "action": "dismiss" }),
        ),
        (
            "/api/v1/mail/calendars/deleted/restore",
            json!({ "ids": [ids["eventId"]] }),
        ),
    ] {
        let mut absent_body = body.clone();
        if let Some(id) = absent_body.get_mut("eventId") {
            *id = json!("987654321");
        } else {
            absent_body["ids"] = json!(["987654321"]);
        }
        let foreign = c.post(path, &body).await;
        let absent = c.post(path, &absent_body).await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{path}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path}");
    }
    let deleted = c.get("/api/v1/mail/calendars/deleted").await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(deleted.json()["items"], json!([]));

    // Review L5: a message of one's own, added to the other person's
    // calendar, reads like a calendar that does not exist (another person's
    // real calendar: tests/mail.rs, other_peoples_ids_are_not_found_on_every_mail_route).
    if let Some(mine) = own_message(c).await {
        let add = format!("/api/v1/mail/messages/{mine}/invitation/add");
        let foreign = c
            .post(&add, &json!({ "calendarId": ids["calendarId"] }))
            .await;
        let absent = c.post(&add, &json!({ "calendarId": "987654321" })).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
    }

    // Drafts, from an account of one's own: another's message as the saved
    // copy (to save over, to send from) or another's folder as the Drafts
    // folder reads exactly like one that does not exist, and nothing is
    // saved, sent or chosen.
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    if let Some(own) = accounts[0]["id"].as_str() {
        let before = c
            .get(&format!("/api/v1/mail/accounts/{own}/drafts-folder"))
            .await
            .json();
        // Without files kept from it, a saved copy that is not one's own is no
        // predecessor: the text is saved as a new copy of one's own, nothing
        // of the other person's is touched, and the answer is the same as for
        // one that does not exist (ids aside).
        let path = format!("/api/v1/mail/accounts/{own}/drafts");
        let body = |id: &str| json!({ "savedCopyId": id, "text": "Spy" });
        let foreign = c.post(&path, &body(&ids["messageId"])).await;
        let absent = c.post(&path, &body("987654321")).await;
        assert_eq!(foreign.status, absent.status, "{}", foreign.body);
        if foreign.status == StatusCode::OK {
            for r in [&foreign, &absent] {
                assert_eq!(r.json()["note"], "removed_elsewhere", "{}", r.body);
                assert_eq!(r.json()["oldCopy"], "none", "{}", r.body);
            }
        } else {
            assert_eq!(foreign.status, StatusCode::CONFLICT, "{}", foreign.body);
            assert_eq!(foreign.body, absent.body);
        }
        // Keeping a copy of one's own draft over another's message as "the
        // other copy": answered exactly like one that does not exist (no
        // other copy to choose against, `changed_again`), and nothing is
        // moved.
        if foreign.status == StatusCode::OK {
            let mine = foreign.json();
            let choose = format!(
                "/api/v1/mail/messages/{}/draft/choose",
                mine["messageId"].as_str().unwrap()
            );
            for keep in ["mine", "other"] {
                let body = |id: &str| json!({ "draftId": mine["draftId"], "otherCopyId": id, "keep": keep });
                let foreign = c.post(&choose, &body(&ids["messageId"])).await;
                let absent = c.post(&choose, &body("987654321")).await;
                assert_eq!(foreign.status, StatusCode::OK, "{}", foreign.body);
                assert_eq!(
                    foreign.json()["outcome"],
                    "changed_again",
                    "{}",
                    foreign.body
                );
                assert_eq!(foreign.json()["trashed"], json!([]));
                assert_eq!(foreign.json()["otherCopyId"], Value::Null);
                assert_eq!(foreign.body, absent.body);
            }
        }
        let cases: Vec<(String, BodyWith<'_>)> = vec![
            (
                format!("/api/v1/mail/accounts/{own}/drafts"),
                Box::new(|id| json!({ "savedCopyId": id, "keptAttachments": [0], "text": "Spy" })),
            ),
            (
                format!("/api/v1/mail/accounts/{own}/drafts-folder"),
                Box::new(|id| json!({ "action": "choose", "folderId": id })),
            ),
        ];
        for (path, body) in &cases {
            let key = if path.ends_with("-folder") {
                "folderId"
            } else {
                "messageId"
            };
            let foreign = c.post(path, &body(&ids[key])).await;
            let absent = c.post(path, &body("987654321")).await;
            // 422 (`savedCopyId` or `folderId` `not_found`), or 409 when the
            // account has no Drafts folder: the same either way.
            assert!(
                matches!(
                    foreign.status,
                    StatusCode::UNPROCESSABLE_ENTITY | StatusCode::CONFLICT
                ),
                "{path}: {}",
                foreign.body
            );
            assert_eq!(foreign.status, absent.status, "{path}");
            assert_eq!(foreign.body, absent.body, "{path}");
        }
        // The copies saved above change the folder's counts, not the choice.
        let after = c
            .get(&format!("/api/v1/mail/accounts/{own}/drafts-folder"))
            .await
            .json();
        assert_eq!(
            before["folder"]["id"], after["folder"]["id"],
            "no folder was chosen"
        );
        assert_eq!(before["chosen"], after["chosen"], "no folder was chosen");
    }
}

/// A request body with the given id in it.
type BodyWith<'a> = Box<dyn Fn(&str) -> Value + 'a>;

/// Search (a route without ids in its path) finds none of that mail, and the
/// ids as search scope are "not found" like ids that do not exist.
async fn search_finds_none(c: &mut Client<'_>, ids: &HashMap<&'static str, String>) {
    let found = c
        .post("/api/v1/mail/search", &json!({ "q": "Private" }))
        .await;
    assert_eq!(found.status, StatusCode::OK, "{}", found.body);
    assert_eq!(found.json()["total"], 0, "{}", found.body);
    assert_eq!(found.json()["items"], json!([]));
    for key in ["accountId", "folderId"] {
        let foreign = c
            .post(
                "/api/v1/mail/search",
                &json!({ "q": "Private", key: ids[key] }),
            )
            .await;
        let absent = c
            .post(
                "/api/v1/mail/search",
                &json!({ "q": "Private", key: "987654321" }),
            )
            .await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
    }
    // The folder filter, with words and without.
    for words in [json!("Private"), Value::Null] {
        let at = |id: &str| json!({ "q": words, "folderIds": [id], "unread": true });
        let foreign = c.post("/api/v1/mail/search", &at(&ids["folderId"])).await;
        let absent = c.post("/api/v1/mail/search", &at("987654321")).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
    }
    // Search On The Mail Server: the account, or a folder with an account
    // of one's own; never reaches that mail server.
    let server = "/api/v1/mail/search/server";
    let own = c.get("/api/v1/mail/accounts").await.json()[0]["id"]
        .as_str()
        .map(str::to_owned);
    let mut cases = vec![
        (
            json!({ "accountId": ids["accountId"], "q": "Private" }),
            json!({ "accountId": "987654321", "q": "Private" }),
        ),
        (
            json!({ "accountId": ids["accountId"], "folderId": ids["folderId"], "q": "Private" }),
            json!({ "accountId": "987654321", "folderId": "987654321", "q": "Private" }),
        ),
    ];
    if let Some(own) = own {
        cases.push((
            json!({ "accountId": own, "folderId": ids["folderId"], "q": "Private" }),
            json!({ "accountId": own, "folderId": "987654321", "q": "Private" }),
        ));
    }
    for (foreign_body, absent_body) in cases {
        let foreign = c.post(server, &foreign_body).await;
        let absent = c.post(server, &absent_body).await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{foreign_body}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{foreign_body}");
    }
    // Opening a hit of another person's folder (any UID): not found, and
    // never reaches that mail server.
    let open = "/api/v1/mail/search/server/open";
    let at = |folder: &str| json!({ "folderId": folder, "uidvalidity": 1, "uid": 1 });
    let foreign = c.post(open, &at(&ids["folderId"])).await;
    let absent = c.post(open, &at("987654321")).await;
    let malformed = c.post(open, &at("abc")).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, malformed.body);
}

/// Every mail route (reading, sending, limits, Sent-copy outcomes) answers `403
/// forbidden` for this session, whatever the ids.
#[allow(clippy::too_many_lines)] // one body per route that reads its body first
async fn every_mail_route_forbidden(c: &mut Client<'_>, s: &TestServer) {
    let (_, table) = routes(&s.state);
    let ids: HashMap<&'static str, String> = [
        "accountId",
        "folderId",
        "conversationId",
        "messageId",
        "idempotencyKey",
        "index",
        "contactId",
        "bookId",
        "calendarId",
        "eventId",
        "senderId",
        "listId",
        "changeId",
        "transferId",
        "mergeId",
        "token",
        "tagId",
        "savedSearchId",
        "signatureId",
        "templateId",
        "fileId",
        "scheduledId",
        "snoozeId",
    ]
    .into_iter()
    .map(|k| (k, "1".to_owned()))
    .collect();
    let mut checked = Vec::new();
    for r in table.iter().filter(|r| r.access == Access::Mail) {
        // Without a body, and with a valid one where the route takes one:
        // refused either way, before anything is read.
        let mut bodies = vec![None];
        if let Some(body) = action_body(&r.method, r.path, &ids) {
            bodies.push(Some(body));
        } else if [
            "/mail/contacts/delete",
            "/mail/contacts/deleted/restore",
            "/mail/contacts/export",
            "/mail/contacts/recipients",
            "/mail/calendars/deleted/restore",
        ]
        .contains(&r.path)
        {
            bodies.push(Some(json!({ "ids": ["1"] })));
        } else if r.path == "/mail/calendars/reminders/state" {
            bodies.push(Some(
                json!({ "eventId": "1", "occurrence": 0, "action": "dismiss" }),
            ));
        }
        for body in &bodies {
            let res = c
                .send(r.method.clone(), &fill(r.path, &ids), body.as_ref(), &[])
                .await;
            assert_eq!(
                (res.status, res.code().as_str()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{} {} {body:?}: {}",
                r.method,
                r.path,
                res.body
            );
        }
        checked.push(r.path);
    }
    for path in [
        "/mail/limits",
        "/mail/search",
        "/mail/accounts/{accountId}/send",
        "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
        "/mail/messages/{messageId}/attachments/{index}",
        "/mail/messages/{messageId}/attachment-archive",
        "/mail/folders/{folderId}/flags",
        "/mail/folders/{folderId}/move",
        "/mail/address-books/{bookId}/contacts",
        "/mail/contacts/{contactId}/copy",
        "/mail/contacts/delete",
        "/mail/contacts/deleted",
        "/mail/contacts/deleted/restore",
        "/mail/contacts/export",
        "/mail/contacts/recipients",
        "/mail/calendars/{calendarId}/events",
        "/mail/calendars/{calendarId}/free-busy",
        "/mail/calendars/events/{eventId}",
        "/mail/calendars/events/{eventId}/editor",
        "/mail/calendars/events/{eventId}/delete",
        "/mail/calendars/deleted",
        "/mail/calendars/deleted/restore",
        "/mail/calendars/reminders",
        "/mail/calendars/reminders/state",
        "/mail/calendar-settings",
        "/mail/calendars/events/{eventId}/answer",
        "/mail/messages/{messageId}/invitation",
        "/mail/messages/{messageId}/invitation/answer",
        "/mail/messages/{messageId}/invitation/update",
        "/mail/messages/{messageId}/invitation/remove",
        "/mail/messages/{messageId}/invitation/add",
        "/mail/accounts/{accountId}/drafts-folder",
        "/mail/accounts/{accountId}/drafts",
        "/mail/messages/{messageId}/draft",
        "/mail/messages/{messageId}/draft/choose",
        "/mail/messages/{messageId}/draft/save-to-sent",
        "/mail/accounts/{accountId}/calendars/subscriptions",
        "/mail/calendars/{calendarId}/subscription",
        "/mail/calendars/{calendarId}/subscription/refresh",
        "/mail/calendars/{calendarId}/subscription/restore",
        "/mail/calendars/subscriptions/removed",
        "/mail/calendars/{calendarId}/import",
        "/mail/calendars/imports/{token}/preview",
        "/mail/calendars/imports/{token}/events",
        "/mail/calendars/imports/{token}",
        "/mail/calendars/{calendarId}/export",
        "/mail/tags",
        "/mail/tags/adopt",
        "/mail/tags/common",
        "/mail/tags/{tagId}",
        "/mail/tags/{tagId}/conversations",
        "/mail/tags/{tagId}/places",
        "/mail/tags/{tagId}/remove",
        "/mail/tags/{tagId}/restore",
        "/mail/folders/{folderId}/tag-rules",
        "/mail/folders/{folderId}/tags",
        "/mail/search/server",
        "/mail/search/server/open",
        "/mail/saved-searches",
        "/mail/saved-searches/{savedSearchId}",
        "/mail/saved-searches/{savedSearchId}/remove",
        "/mail/saved-searches/{savedSearchId}/restore",
        "/mail/signatures",
        "/mail/signatures/{signatureId}",
        "/mail/signatures/{signatureId}/remove",
        "/mail/signatures/{signatureId}/restore",
        "/mail/signature-defaults",
        "/mail/signature-settings",
        "/mail/templates",
        "/mail/templates/{templateId}",
        "/mail/templates/{templateId}/files/{fileId}",
        "/mail/templates/{templateId}/remove",
        "/mail/templates/{templateId}/restore",
        "/mail/scheduled",
        "/mail/accounts/{accountId}/scheduled",
        "/mail/scheduled/{scheduledId}/pause",
        "/mail/scheduled/{scheduledId}/time",
        "/mail/scheduled/{scheduledId}/send-now",
        "/mail/scheduled/{scheduledId}/keep-as-draft",
        "/mail/scheduled/resume-held",
        "/mail/snoozed",
        "/mail/folders/{folderId}/snooze",
        "/mail/snoozed/{snoozeId}/time",
        "/mail/snoozed/{snoozeId}/wake",
        "/mail/accounts/{accountId}/snoozed-folder",
    ] {
        assert!(checked.contains(&path), "{path} is a mail route");
    }
}

/// A message whose attachment names try every unsafe trick (Save All).
fn unsafe_names_mail() -> String {
    "From: Mallory <mallory@example.net>\r\n\
To: ada@example.com, bea@example.org\r\n\
Subject: Unsafe Names\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <unsafe-names@example.net>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
\r\n\
Files.\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"../../../../Users/Public/evil.bat\"\r\n\
\r\n\
one\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename*=UTF-8''..%5C..%5CWindows%5CSystem32%5Cx.dll\r\n\
\r\n\
two\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"AUX.txt\"\r\n\
\r\n\
three\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename*=UTF-8''a%01b%1Fc%7F%E2%80%AEtxt.exe\r\n\
\r\n\
four\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"..\"\r\n\
\r\n\
five\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"C:evil.txt\"\r\n\
\r\n\
six\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"LONGNAME.pdf\"\r\n\
\r\n\
seven\r\n\
--b--\r\n"
        .replace("LONGNAME", &"y".repeat(300))
}

/// The id of the message with the unsafe names, in this person's own copy.
async fn unsafe_message(c: &mut Client<'_>) -> String {
    message_with_subject(c, "Unsafe Names").await
}

/// The id of the Inbox message with `subject`, in this person's own copy.
async fn message_with_subject(c: &mut Client<'_>, subject: &str) -> String {
    let ids = ids_of(c).await;
    let inbox = &ids["folderId"];
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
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
            if m["subject"] == subject {
                return m["id"].as_str().unwrap().to_owned();
            }
        }
    }
    panic!("the message {subject:?} is listed")
}

/// A message with `count` small attachments, `f0.txt` …
fn many_attachments_mail(subject: &str, count: usize) -> String {
    let mut raw = String::from("From: Sam <sam@example.org>\r\nTo: ada@example.com\r\nSubject: ");
    raw.push_str(subject);
    raw.push_str("\r\nDate: Mon, 03 Jun 2024 12:00:00 +0000\r\nMessage-ID: <");
    raw.push_str(&subject.replace(' ', "-"));
    raw.push_str(
        "@example.org>\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nMany.\r\n",
    );
    for i in 0..count {
        raw.push_str(
            "--b\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=\"f",
        );
        raw.push_str(&i.to_string());
        raw.push_str(".txt\"\r\n\r\nx\r\n");
    }
    raw.push_str("--b--\r\n");
    raw
}

/// Save All takes at most 100 files: 100 make one ZIP of 100 entries; 101 are
/// refused with `413 message_too_large` before anything is decoded or sent,
/// with no file name and no slot left taken. (No test here produces
/// `x-attachments-left-out`: see the core test
/// `listed_sizes_match_the_decoded_bytes_for_malformed_bodies`, which shows the
/// listed sizes are exact with this parser, so that header is a defence only.)
#[tokio::test]
async fn save_all_takes_at_most_100_files() {
    let (fake, s) = mailfake::start().await;
    fake.add_raw_message(
        "INBOX",
        many_attachments_mail("Hundred Files", 100).as_bytes(),
    );
    fake.add_raw_message(
        "INBOX",
        many_attachments_mail("Hundred And One Files", 101).as_bytes(),
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let hundred = message_with_subject(&mut ada, "Hundred Files").await;
    let over = message_with_subject(&mut ada, "Hundred And One Files").await;
    let path = |id: &str| format!("/api/v1/mail/messages/{id}/attachment-archive");

    let r = ada.get(&path(&hundred)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(common::zip_entries(&r.bytes).len(), 100);
    assert_eq!(r.headers.get("x-attachments-left-out"), None);

    let r = ada.get(&path(&over)).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large"),
        "{}",
        r.body
    );
    assert_eq!(r.headers.get("content-disposition"), None);
    assert_eq!(s.state.downloads_running(), 0, "no slot is left taken");
}

/// Save All (`GET /mail/messages/{messageId}/attachment-archive`): the
/// owner's Mailbox Login and WeMailIt-password sessions get the ZIP; another
/// person's message reads exactly like a missing one (no ZIP, no file name);
/// recovery and single sign-on sessions are refused by the sweep above; a
/// browser request from outside the app is refused before anything is looked
/// up; and entry names from the sender are made safe. The limits are in
/// `save_all_keeps_the_download_limits` (size, slot, rate) and
/// `save_all_takes_at_most_100_files`.
#[tokio::test]
async fn save_all_is_only_for_the_owner_and_names_are_made_safe() {
    let (fake, s) = mailfake::start().await;
    s.add_user(ADA, USER_PASSWORD).await;
    fake.add_raw_message("INBOX", unsafe_names_mail().as_bytes());
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let ada_id = unsafe_message(&mut ada).await;
    let bea_id = unsafe_message(&mut bea).await;
    let path = |id: &str| format!("/api/v1/mail/messages/{id}/attachment-archive");

    let r = ada.get(&path(&ada_id)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.headers.get("content-disposition").unwrap(),
        "attachment; filename=\"attachments.zip\"; filename*=UTF-8''attachments.zip"
    );
    let names: Vec<String> = common::zip_entries(&r.bytes)
        .into_iter()
        .map(|(n, _, method)| {
            assert_eq!(method, 0, "stored only");
            n
        })
        .collect();
    assert_eq!(
        names,
        [
            "_.._.._.._Users_Public_evil.bat",
            "_.._Windows_System32_x.dll",
            "_AUX.txt",
            "a_b_c__txt.exe",
            "attachment",
            "C_evil.txt",
            format!("{}.pdf", "y".repeat(116)).as_str(),
        ]
    );
    for name in &names {
        assert!(!name.contains(['/', '\\', ':']), "{name}");
        assert!(
            !name.chars().any(|c| c.is_control() || c == '\u{202E}'),
            "{name}"
        );
        assert!(name != ".." && !name.starts_with('.'), "{name}");
    }

    // Ada's WeMailIt-password session reads her own mail too.
    let mut local = s.client();
    assert_eq!(local.login(ADA, USER_PASSWORD).await.status, StatusCode::OK);
    assert_eq!(local.get(&path(&ada_id)).await.status, StatusCode::OK);

    // Bea's copy, named by Ada: exactly what a missing message gets.
    let foreign = ada.get(&path(&bea_id)).await;
    let missing = ada.get(&path("987654321")).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, missing.body);
    assert_eq!(foreign.headers.get("content-disposition"), None);
    // Bea's own works.
    assert_eq!(bea.get(&path(&bea_id)).await.status, StatusCode::OK);

    // A link in a message or on another site: refused before anything is read.
    for site in ["cross-site", "same-site", "none"] {
        let r = ada
            .send(
                Method::GET,
                &path(&ada_id),
                None,
                &[("sec-fetch-site", site), ("sec-fetch-mode", "navigate")],
            )
            .await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{site}"
        );
        assert_eq!(r.headers.get("content-disposition"), None);
    }
}

/// Save All holds no more of the server than one attachment download: a ZIP
/// over the one-attachment limit is refused before anything is sent, and it
/// takes a download slot and counts towards the download rate.
#[tokio::test]
async fn save_all_keeps_the_download_limits() {
    let (_fakes, s) = mailfake::start_with(
        FakeSmtpOptions::default(),
        |mut o| {
            o.limits.max_attachment_download_size = 8;
            o
        },
        |b| {
            let mut policies = Policies::default();
            policies.mail_download.max = 2;
            b.throttle(&policies)
        },
    )
    .await;
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let id = own_message(&mut ada).await.unwrap();
    let path = format!("/api/v1/mail/messages/{id}/attachment-archive");
    // `a.pdf` is 9 bytes: over the limit of 8.
    for _ in 0..2 {
        let r = ada.get(&path).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::PAYLOAD_TOO_LARGE, "message_too_large"),
            "{}",
            r.body
        );
    }
    // Both counted as downloads: the third is over the rate.
    let r = ada.get(&path).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    assert_eq!(s.state.downloads_running(), 0, "no slot is left taken");
}

/// Two fake IMAP servers: the real Mail Server, where Bea has her mailbox and a
/// message, and one the attacker controls, where Bea's address has the attacker's
/// password. The server trusts both certificates and its Mail Server is the first.
async fn real_and_attacker_servers(
    policies: Option<&Policies>,
) -> (FakeImap, FakeImap, TestServer) {
    let real = FakeImap::start().await;
    real.add_user(BEA, BEA_PASSWORD);
    real.add_message(
        "INBOX",
        "<private@example.org>",
        "Private Matter",
        "Only Bea should read this.",
    );
    let attacker = FakeImap::start().await;
    attacker.add_user(BEA, ATTACKER_PASSWORD);
    let hooks = TestHooks::trust_roots(&[
        real.certificate_der().to_vec(),
        attacker.certificate_der().to_vec(),
    ])
    .unwrap();
    let mut b = TestServer::builder().mail(MailOptions {
        test_hooks: hooks,
        ..MailOptions::default()
    });
    if let Some(p) = policies {
        b = b.throttle(p);
    }
    let s = b.build();
    s.set_up().await;
    mailfake::point_mail_server(&s, real.port()).await;
    (real, attacker, s)
}

/// A sign-in settings body with `mailbox` as Mailbox Login and the rest as now.
#[allow(clippy::needless_pass_by_value)] // callers build the values in place
fn sign_in_body(current: &Value, local: Value, mailbox: Value) -> Value {
    let providers: Vec<Value> = current["singleSignOn"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            json!({ "id": p["id"], "type": p["type"], "buttonName": p["buttonName"],
                    "issuer": p["issuer"], "clientId": p["clientId"] })
        })
        .collect();
    json!({
        "localAccounts": local,
        "mailboxLogin": mailbox,
        "singleSignOn": { "enabled": current["singleSignOn"]["enabled"], "providers": providers }
    })
}

fn custom_imap(port: u16) -> Value {
    json!({ "enabled": true, "server": "custom",
            "customImap": { "host": "127.0.0.1", "port": port, "security": "tls" },
            "allowedDomains": ["example.com", "example.org"] })
}

async fn audit_entries(s: &TestServer, action: &str) -> Vec<Value> {
    let mut a = s.client();
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    let log = a.get("/api/v1/admin/audit-log?limit=100").await.json();
    log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == action)
        .cloned()
        .collect()
}

async fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.state
        .db()
        .call(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .await
        .unwrap()
}

/// Finding 1, administrator: pointing Mailbox Login at a server the administrator
/// controls does not open Bea's existing mail. Changing the verifying server ends
/// every Mailbox Login session and deletes the passwords checked by the old one,
/// audited with counts.
#[tokio::test]
async fn a_custom_verifier_does_not_open_existing_mail() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 1);
    // Bea herself finds the message by searching.
    let found = bea
        .post("/api/v1/mail/search", &json!({ "q": "Private" }))
        .await
        .json();
    assert_eq!(found["total"], 1, "{found}");
    assert_eq!(found["items"][0]["accountId"], bea_ids["accountId"]);

    let mut admin = s.client();
    admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(attacker.port()),
    );
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Bea's session ended and her stored password is gone.
    assert_eq!(
        bea.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 0);
    // Newest first (the earlier one is from pointing the Mail Server at setup).
    let entries = audit_entries(&s, "mail.trust_withdrawn").await;
    assert_eq!(entries[0]["details"]["verifierChanged"], true);
    assert_eq!(entries[0]["details"]["mailServerChanged"], false);
    assert_eq!(entries[0]["details"]["mailboxSessionsEnded"], 1);
    assert_eq!(entries[0]["details"]["mailPasswordsDeleted"], 1);

    // The administrator signs in as Bea through their own server: no mail.
    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(atk.get("/api/v1/mail/accounts").await.body, "[]");
    none_reachable(&mut atk, &s, &bea_ids).await;
}

/// Link Mailbox review H1: a Mailbox Login session checked by another server
/// cannot unlink (nor reach in any way) the person's account at the Mail
/// Server, even after it confirmed it is you with that server's password:
/// `404` as for an unknown account, and the account is not hidden.
#[tokio::test]
async fn a_custom_verifier_session_cannot_unlink_the_mail_server_account() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;
    let account = bea_ids["accountId"].clone();

    let mut admin = s.client();
    admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(attacker.port()),
    );
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = atk
        .post(
            "/api/v1/account/confirm",
            &json!({ "password": ATTACKER_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for id in [account.as_str(), "1", "2", "3"] {
        let r = atk
            .post(&format!("/api/v1/account/mailbox/{id}/unlink"), &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.body);
        let r = atk
            .put(
                &format!("/api/v1/account/mailbox/{id}/password"),
                &json!({ "password": ATTACKER_PASSWORD }),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{id}: {}", r.body);
    }
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM mail_account_links WHERE state = 'unlinked'"
        )
        .await,
        0
    );
    assert_eq!(
        audit_entries(&s, "mail.mailbox_unlinked").await,
        Vec::<Value>::new()
    );
}

/// Finding 1, Mail Server re-point: the administrator points the Mail Server at
/// their own server; the Mailbox Login session verified there gets only mail from
/// there, never the mail cached from the old Mail Server.
#[tokio::test]
async fn re_pointing_the_mail_server_does_not_open_existing_mail() {
    let (real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;

    mailfake::point_mail_server(&s, attacker.port()).await;
    assert_eq!(
        bea.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 0);
    let entries = audit_entries(&s, "mail.trust_withdrawn").await;
    let last = entries.first().unwrap();
    assert_eq!(last["details"]["mailServerChanged"], true);
    assert_eq!(last["details"]["mailPasswordsDeleted"], 1);

    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = atk.get("/api/v1/mail/accounts").await.json();
    for a in accounts.as_array().unwrap() {
        assert_ne!(
            a["id"].as_str().unwrap(),
            bea_ids["accountId"],
            "{accounts}"
        );
    }
    none_reachable(&mut atk, &s, &bea_ids).await;
    // Neither the flags nor the move route reached a mail server with her ids:
    // the old Mail Server got no change, and her message is still in its INBOX.
    for verb in ["STORE", "MOVE", "COPY", "EXPUNGE"] {
        assert!(!real.received(verb), "{verb} reached the old Mail Server");
        assert!(
            !attacker.received(verb),
            "{verb} reached the new Mail Server"
        );
    }
    assert_eq!(real.uids("INBOX").len(), 1);
}

/// Finding 1, recovery: a recovery session cannot change Mailbox Login (except
/// turning it off) or the Mail Server, but can still repair local sign-in.
#[tokio::test]
async fn recovery_cannot_change_whose_mail_is_opened() {
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let bea_ids = ids_of(&mut bea).await;

    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let si = rec.get("/api/v1/admin/settings/sign-in").await.json();

    // Mailbox Login re-pointed: refused.
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(attacker.port()),
    );
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden")
    );
    // The Mail Server re-pointed or removed: refused.
    let r = rec
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other",
                "imap": { "host": "127.0.0.1", "port": attacker.port(), "security": "tls" },
                "smtp": { "host": "127.0.0.1", "port": attacker.port(), "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = rec.delete("/api/v1/admin/settings/mail-server").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Nothing changed: Bea still reads her mail; the attacker's password fails.
    assert_eq!(
        bea.get(&fill("/mail/conversations/{conversationId}", &bea_ids))
            .await
            .status,
        StatusCode::OK
    );
    let r = s.client().login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Local sign-in can still be repaired, and Mailbox Login turned off.
    let mut local = si["localAccounts"].clone();
    local["selfRegistration"] = json!(true);
    let body = sign_in_body(&si, local, si["mailboxLogin"].clone());
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut off = si["mailboxLogin"].clone();
    off["enabled"] = json!(false);
    let body = sign_in_body(&si, si["localAccounts"].clone(), off);
    let r = rec.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Finding 2: a check that times out after the password was sent counts as a
/// guess; one that fails before (nothing listening) does not.
#[tokio::test]
async fn a_timeout_after_the_password_was_sent_counts() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(MailOptions {
            verify_timeout: Duration::from_secs(1),
            ..mailfake::options(&fake)
        })
        .throttle(&policies)
        .build();
    s.set_up().await;

    // Nothing listening: not a guess, however often.
    mailfake::point_mail_server(&s, mailfake::closed_port()).await;
    let mut c = s.client();
    for _ in 0..3 {
        assert_eq!(
            c.login_mailbox(ADA, "Guess-Number-One").await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    // The server takes the password and never answers: a guess.
    mailfake::point_mail_server(&s, fake.port()).await;
    let (_reached, release) = fake.hold("AUTHENTICATE");
    let r = c.login_mailbox(ADA, "Guess-Number-Two").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let offered = fake.passwords_offered().len();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(fake.passwords_offered().len(), offered);
    release.notify_one();
}

/// Finding 3: the pair lock is reserved when an attempt starts, so a second
/// attempt while the first is still being checked is refused without contact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_mailbox_attempts_cannot_exceed_the_pair_lock() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(&policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let (reached, release) = fake.hold("AUTHENTICATE");
    let mut first = s.client();
    let mut second = s.client();
    let a = first.login_mailbox(ADA, "Guess-In-Flight");
    let b = async {
        reached.notified().await;
        let r = second.login_mailbox(ADA, ADA_PASSWORD).await;
        release.notify_one();
        r
    };
    let (a, b) = tokio::join!(a, b);
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    assert_eq!(b.status, StatusCode::TOO_MANY_REQUESTS, "{}", b.body);
    assert!(!fake.passwords_offered().iter().any(|p| p == ADA_PASSWORD));
}

/// Finding 3, local sign-in: parallel wrong passwords get one check, not four.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_local_attempts_cannot_exceed_the_pair_lock() {
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder().throttle(&policies).build();
    s.set_up().await;
    s.add_user("carl@example.com", USER_PASSWORD).await;
    let (mut c1, mut c2, mut c3, mut c4) = (s.client(), s.client(), s.client(), s.client());
    let (r1, r2, r3, r4) = tokio::join!(
        c1.login("carl@example.com", "Wrong-Password-One"),
        c2.login("carl@example.com", "Wrong-Password-Two"),
        c3.login("carl@example.com", "Wrong-Password-Three"),
        c4.login("carl@example.com", "Wrong-Password-Four"),
    );
    let statuses = [r1.status, r2.status, r3.status, r4.status];
    let checked = statuses
        .iter()
        .filter(|s| **s == StatusCode::UNAUTHORIZED)
        .count();
    let refused = statuses
        .iter()
        .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!((checked, refused), (1, 3), "{statuses:?}");
}

/// Finding 5: a mail server that is unavailable (`NO [UNAVAILABLE]`) is not a
/// rejected password and does not count.
#[tokio::test]
async fn an_unavailable_mail_server_is_not_a_guess() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(&policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    fake.set_login_reply(Some("NO [UNAVAILABLE] Try again later"));
    let mut c = s.client();
    for _ in 0..3 {
        let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
        assert_eq!(r.code(), "invalid_credentials");
    }
    fake.set_login_reply(None);
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Recorded (repeats are coalesced into one entry).
    let entries = audit_entries(&s, "auth.mailbox_check_unavailable").await;
    assert_ne!(entries.len(), 0);
}

/// Finding 6: one client address cannot queue more checks than its share.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_client_cannot_queue_more_checks_than_its_share() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    let s = TestServer::builder()
        .mail(MailOptions {
            verify_per_client: 1,
            ..mailfake::options(&fake)
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let (reached, release) = fake.hold("AUTHENTICATE");
    let mut first = s.client();
    let mut second = s.client();
    let mut elsewhere = s.client();
    elsewhere.ip = "198.51.100.9:1".parse().unwrap();
    let a = first.login_mailbox(ADA, ADA_PASSWORD);
    let b = async {
        reached.notified().await;
        let connections = fake.connections();
        let same = second.login_mailbox(BEA, BEA_PASSWORD).await;
        assert_eq!(fake.connections(), connections, "refused without contact");
        let other = elsewhere.login_mailbox(BEA, BEA_PASSWORD).await;
        release.notify_one();
        (same, other)
    };
    let (a, (same, other)) = tokio::join!(a, b);
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(same.status, StatusCode::TOO_MANY_REQUESTS, "{}", same.body);
    assert_eq!(other.status, StatusCode::OK, "{}", other.body);
}

/// Finding 7: Mailbox Login creates at most the configured number of people;
/// beyond it the answer is the uniform 401, audited. Address variants share one
/// throttle budget.
#[tokio::test]
async fn mailbox_login_creates_at_most_the_configured_people() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    fake.add_user(BEA, BEA_PASSWORD);
    let s = TestServer::builder()
        .mail(MailOptions {
            max_mailbox_people: 1,
            ..mailfake::options(&fake)
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let mut c = s.client();
    assert_eq!(
        c.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let wrong = s
        .client()
        .login_mailbox(BEA, "Wrong-Mailbox-Password")
        .await;
    let r = s.client().login_mailbox(BEA, BEA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.body, wrong.body);
    assert_eq!(
        audit_entries(&s, "auth.mailbox_people_limit").await.len(),
        1
    );
    // Ada, already created, still signs in.
    assert_eq!(
        s.client().login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn address_variants_share_one_throttle_budget() {
    let fake = FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = Policies::default();
    policies.login_pair.free_failures = 1;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(&policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;
    let mut c = s.client();
    let r = c
        .login_mailbox("Ada+Spring@Example.COM", "Guess-Number-One")
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

/// Finding 8: the private-network statement is a stored Mail Server setting,
/// default off, set through the administrator API.
#[tokio::test]
async fn the_private_network_statement_is_stored_and_off_by_default() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let view = a.get("/api/v1/admin/settings/mail-server").await.json();
    assert_eq!(view["mailServer"]["privateNetwork"], false, "{view}");
    // Mailbox Login checks passwords against this server: another host needs
    // "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other", "privateNetwork": true,
                "imap": { "host": "mail.internal.example", "port": 993, "security": "tls" },
                "smtp": { "host": "mail.internal.example", "port": 465, "security": "tls" } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let view = a.get("/api/v1/admin/settings/mail-server").await.json();
    assert_eq!(view["mailServer"]["privateNetwork"], true, "{view}");
}

/// Finding 10: a password rejected late (by a sync that started before a newer
/// password was stored) deletes nothing: the newer password and every session
/// stay, and the Sync answers `502` to be tried again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_rejection_keeps_a_newer_password_and_its_session() {
    let (fake, s) = mailfake::start().await;
    fake.add_user(ADA, "Ada-Mailbox-Old-1");
    let mut old = mailbox_user(&s, ADA, "Ada-Mailbox-Old-1").await;
    let ids = ids_of(&mut old).await;
    let version_sql = "SELECT version FROM mail_secrets";
    let v1 = count(&s, version_sql).await;
    s.clock.advance(10);

    // The password changes on the mail server; a sync with the old one stalls.
    fake.add_user(ADA, "Ada-Mailbox-New-2");
    let (reached, release) = fake.hold("AUTHENTICATE");
    let sync = fill("/mail/accounts/{accountId}/sync", &ids);
    let mut new = s.client();
    let stalled = old.send(Method::POST, &sync, None, &[]);
    let meanwhile = async {
        reached.notified().await;
        let r = new.login_mailbox(ADA, "Ada-Mailbox-New-2").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        // Wait until the new password is stored (the sign-in may store it in
        // the background, after answering): the stalled sync must only go on
        // once it is, or this tests nothing.
        let deadline = std::time::Instant::now() + common::SYNC_DEADLINE;
        while count(&s, version_sql).await == v1 {
            assert!(
                std::time::Instant::now() < deadline,
                "the new password was not stored within {:?}",
                common::SYNC_DEADLINE
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        release.notify_one();
    };
    let (stalled, ()) = tokio::join!(stalled, meanwhile);
    assert!(!stalled.status.is_success(), "{}", stalled.body);

    let v2 = count(&s, version_sql).await;
    assert_ne!(v2, v1, "the newer password is still stored");
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 1);
    assert_eq!(
        new.get("/api/v1/auth/session").await.status,
        StatusCode::OK,
        "the session that stored it stays"
    );
    // The refusal was about a password no longer stored: no session ends
    // (a stale refusal ends nothing; a later refusal of the stored password
    // is handled as always), and the Sync is answered with a retryable error.
    assert_eq!(stalled.status, StatusCode::BAD_GATEWAY, "{}", stalled.body);
    assert_eq!(
        old.get("/api/v1/auth/session").await.status,
        StatusCode::OK,
        "a stale refusal ends no session"
    );
    let r = new.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

// ---------------------------------------------------------------------------
// Sending under the same rules
// ---------------------------------------------------------------------------

/// [`real_and_attacker_servers`] with a fake SMTP server beside each IMAP server
/// (Bea's real password on the real pair, the attacker's on theirs). The Mail
/// Server is the real pair.
struct SendingServers {
    real_smtp: FakeSmtp,
    attacker_imap: FakeImap,
    attacker_smtp: FakeSmtp,
    _real_imap: FakeImap,
}

async fn real_and_attacker_with_smtp() -> (SendingServers, TestServer) {
    let real = FakeImap::start().await;
    real.add_user(BEA, BEA_PASSWORD);
    real.add_message(
        "INBOX",
        "<private@example.org>",
        "Private Matter",
        "Only Bea should read this.",
    );
    let real_smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![(BEA.to_owned(), BEA_PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let attacker = FakeImap::start().await;
    attacker.add_user(BEA, ATTACKER_PASSWORD);
    let attacker_smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![(BEA.to_owned(), ATTACKER_PASSWORD.to_owned())],
        ..FakeSmtpOptions::default()
    })
    .await;
    let hooks = TestHooks::trust_roots(&[
        real.certificate_der().to_vec(),
        real_smtp.certificate_der().to_vec(),
        attacker.certificate_der().to_vec(),
        attacker_smtp.certificate_der().to_vec(),
    ])
    .unwrap();
    let s = TestServer::builder()
        .mail(MailOptions {
            test_hooks: hooks,
            ..MailOptions::default()
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_servers(&s, real.port(), real_smtp.port()).await;
    (
        SendingServers {
            real_smtp,
            attacker_imap: attacker,
            attacker_smtp,
            _real_imap: real,
        },
        s,
    )
}

fn draft(key: &str) -> Value {
    json!({ "idempotencyKey": key, "to": [{ "address": "carl@example.net" }],
            "subject": "Wire The Money", "text": "Please." })
}

/// Bea sends one message from her own account (so a Sent-copy outcome is
/// recorded under her key) and returns her client and ids, with that key.
async fn bea_sends(s: &TestServer) -> (Client<'_>, HashMap<&'static str, String>) {
    let mut bea = mailbox_user(s, BEA, BEA_PASSWORD).await;
    let mut ids = ids_of(&mut bea).await;
    let account = ids["accountId"].clone();
    let r = bea
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &draft("bea-press-1"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = bea
        .get(&format!(
            "/api/v1/mail/accounts/{account}/sent-copies/bea-press-1"
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    ids.insert("idempotencyKey", "bea-press-1".to_owned());
    (bea, ids)
}

/// The review's attack applied to sending: the administrator points Mailbox Login
/// at a server they control and signs in as Bea there. They cannot send from
/// Bea's account, learn about her sends, or reach any of it; nothing reaches her
/// outgoing server.
#[tokio::test]
async fn a_custom_verifier_cannot_send_as_the_victim() {
    let (servers, s) = real_and_attacker_with_smtp().await;
    let (_bea, bea_ids) = bea_sends(&s).await;
    assert_eq!(servers.real_smtp.messages().len(), 1);

    let mut admin = s.client();
    admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let body = sign_in_body(
        &si,
        si["localAccounts"].clone(),
        custom_imap(servers.attacker_imap.port()),
    );
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut atk = s.client();
    let r = atk.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Sending from Bea's account with a real draft: the same 404 as a missing id.
    let account = &bea_ids["accountId"];
    let r = atk
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &draft("atk-press-1"),
        )
        .await;
    let missing = atk
        .post(
            "/api/v1/mail/accounts/987654321/send",
            &draft("atk-press-2"),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(r.body, missing.body);
    // Every id-taking route, the Sent-copy outcome of Bea's send included.
    none_reachable(&mut atk, &s, &bea_ids).await;
    assert_eq!(
        servers.real_smtp.messages().len(),
        1,
        "nothing more was sent"
    );
    assert_eq!(servers.attacker_smtp.messages().len(), 0);
}

/// The administrator points the Mail Server (IMAP and SMTP) at their own pair and
/// signs in as Bea: the session sends only from the account at their server, not
/// from Bea's old account, and a reply linking to Bea's old mail is refused like
/// a missing message.
#[tokio::test]
async fn re_pointing_the_mail_server_cannot_send_from_the_victims_account() {
    let (servers, s) = real_and_attacker_with_smtp().await;
    let (mut bea, bea_ids) = bea_sends(&s).await;

    mailfake::point_mail_servers(
        &s,
        servers.attacker_imap.port(),
        servers.attacker_smtp.port(),
    )
    .await;
    assert_eq!(
        bea.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );

    let mut atk = mailbox_user(&s, BEA, ATTACKER_PASSWORD).await;
    let accounts = atk.get("/api/v1/mail/accounts").await.json();
    let own = accounts[0]["id"].as_str().unwrap().to_owned();
    assert_ne!(own, bea_ids["accountId"], "{accounts}");

    none_reachable(&mut atk, &s, &bea_ids).await;
    // A reply from the attacker's own account to Bea's old message.
    let reply = |key: &str, id: &str| {
        let mut d = draft(key);
        d["link"] = json!({ "kind": "reply", "messageId": id });
        d
    };
    let send = format!("/api/v1/mail/accounts/{own}/send");
    let hidden = atk
        .post(&send, &reply("atk-link-1", &bea_ids["messageId"]))
        .await;
    let missing = atk.post(&send, &reply("atk-link-2", "987654321")).await;
    assert_eq!(
        hidden.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        hidden.body
    );
    assert_eq!(hidden.body, missing.body);
    // A forward naming the attachments of Bea's old message: refused the same
    // way, before any attachment is read.
    let forward = |key: &str, id: &str| {
        let mut d = draft(key);
        d["link"] = json!({ "kind": "forward", "messageId": id });
        d["forwardAttachments"] = json!([0]);
        d
    };
    let hidden = atk
        .post(&send, &forward("atk-fwd-1", &bea_ids["messageId"]))
        .await;
    let missing = atk.post(&send, &forward("atk-fwd-2", "987654321")).await;
    assert_eq!(
        hidden.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        hidden.body
    );
    assert_eq!(hidden.body, missing.body);
    assert!(!hidden.body.contains("a.pdf"), "{}", hidden.body);
    assert_eq!(servers.real_smtp.messages().len(), 1, "only Bea's own send");
    assert_eq!(servers.attacker_smtp.messages().len(), 0);
    // The attacker's own account does send, through their own server.
    let r = atk.post(&send, &draft("atk-own-1")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(servers.attacker_smtp.messages().len(), 1);
    assert_eq!(servers.real_smtp.messages().len(), 1);
}

/// A person with a WeMailIt password keeps seeing an account whose trust was
/// withdrawn (the Mail Server changed), but sending from it is refused before
/// anything is read or any server contacted: its password was deleted and its
/// servers are no longer allowed.
#[tokio::test]
async fn sending_from_an_account_whose_trust_was_withdrawn_is_refused() {
    let (servers, s) = real_and_attacker_with_smtp().await;
    s.add_user(BEA, USER_PASSWORD).await;
    let (_bea, bea_ids) = bea_sends(&s).await;
    let mut local = s.client();
    assert_eq!(local.login(BEA, USER_PASSWORD).await.status, StatusCode::OK);
    let account = bea_ids["accountId"].clone();

    mailfake::point_mail_servers(
        &s,
        servers.attacker_imap.port(),
        servers.attacker_smtp.port(),
    )
    .await;
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_secrets").await, 0);
    let connections = servers.real_smtp.connections();

    let r = local
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &draft("after-withdrawal"),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "mail_authentication_failed"
        ),
        "{}",
        r.body
    );
    assert_eq!(servers.real_smtp.connections(), connections, "no contact");
    assert_eq!(servers.real_smtp.messages().len(), 1);
    assert_eq!(servers.attacker_smtp.messages().len(), 0);
    // Search treats the account like the lists do: the stored mail stays
    // visible to its owner, and asking for it contacts no server.
    let folder = &bea_ids["folderId"];
    let list = local
        .get(&format!("/api/v1/mail/folders/{folder}/conversations"))
        .await;
    let found = local
        .post(
            "/api/v1/mail/search",
            &json!({ "q": "Private", "accountId": account, "folderId": folder }),
        )
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert_eq!(found.status, StatusCode::OK, "{}", found.body);
    assert_eq!(found.json()["total"], 1, "{}", found.body);
    assert_eq!(found.json()["items"][0]["accountId"], account.as_str());
    assert_eq!(servers.real_smtp.connections(), connections, "no contact");
    // The WeMailIt-password session itself goes on.
    assert_eq!(
        local.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );
}

/// Recovery and single sign-on sessions cannot use any mail route: reading,
/// sending, the limits or Sent-copy outcomes all answer `403`.
#[tokio::test]
async fn recovery_and_single_sign_on_sessions_cannot_use_mail_routes() {
    let (servers, s) = real_and_attacker_with_smtp().await;
    s.add_user(BEA, USER_PASSWORD).await;
    let (_bea, _ids) = bea_sends(&s).await;

    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    every_mail_route_forbidden(&mut rec, &s).await;

    // A session of Bea's (who has mail) that came from single sign-on. Since
    // Link Mailbox, such a session opens the linked mailbox at the Mail Server
    // while its password is stored (tests/sso.rs); without one it opens no mail.
    s.state
        .db()
        .call(|c| {
            c.batch("DELETE FROM mail_secrets")?;
            Ok(())
        })
        .await
        .unwrap();
    let mut sso = s.client();
    assert_eq!(sso.login(BEA, USER_PASSWORD).await.status, StatusCode::OK);
    s.state
        .db()
        .call(|c| {
            c.execute(
                "UPDATE sessions SET method = 'sso:test-provider'
                  WHERE method = 'local_accounts'
                    AND user_id = (SELECT id FROM users WHERE email = ?1)",
                [BEA],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    every_mail_route_forbidden(&mut sso, &s).await;
    assert_eq!(servers.real_smtp.messages().len(), 1, "only Bea's own send");
}

/// How often mail syncs by itself applies to all of a person's accounts: a
/// Mailbox Login session that opens every one of them may change it, one that
/// opens only some may read it but not change it (`403 partial_mail_access`).
#[tokio::test]
async fn only_a_session_that_opens_every_account_changes_the_sync_choice() {
    const SETTINGS: &str = "/api/v1/mail/sync-settings";
    let (_real, attacker, s) = real_and_attacker_servers(None).await;
    let mut bea = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    // Bea's session opens her only account: allowed.
    let r = bea.put(SETTINGS, &json!({ "choice": "every30" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // A session checked by another mail server opens only the account there,
    // not the one already stored from the first.
    mailfake::point_mail_server(&s, attacker.port()).await;
    let mut other = s.client();
    let r = other.login_mailbox(BEA, ATTACKER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_sync_choices").await, 1);
    let r = other.put(SETTINGS, &json!({ "choice": "manual" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "partial_mail_access"),
        "{}",
        r.body
    );
    // It can still read the choice, which is unchanged.
    let got = other.get(SETTINGS).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.body);
    assert_eq!(got.json()["choice"], "every30");
}

/// A Mailbox Login session that opens no account (the person has none: the
/// mailbox is not added automatically) proves nothing about the person's
/// mail, so it cannot change the person-wide choice either. A WeMailIt
/// password session of a person without mail accounts still can.
#[tokio::test]
async fn a_mailbox_session_that_opens_no_account_cannot_change_the_sync_choice() {
    const SETTINGS: &str = "/api/v1/mail/sync-settings";
    let (_real, _attacker, s) = real_and_attacker_servers(None).await;
    let mut admin = s.client();
    admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let si = admin.get("/api/v1/admin/settings/sign-in").await.json();
    let mut mailbox = si["mailboxLogin"].clone();
    mailbox["autoAddMailbox"] = json!(false);
    let body = sign_in_body(&si, si["localAccounts"].clone(), mailbox);
    let r = admin.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let mut bea = s.client();
    let r = bea.login_mailbox(BEA, BEA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(bea.get("/api/v1/mail/accounts").await.json(), json!([]));
    let r = bea.put(SETTINGS, &json!({ "choice": "manual" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "partial_mail_access"),
        "{}",
        r.body
    );
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_sync_choices").await, 0);
    let got = bea.get(SETTINGS).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.body);

    // The administrator's password session, also without mail accounts: allowed.
    let r = admin.put(SETTINGS, &json!({ "choice": "every30" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM mail_sync_choices").await, 1);
}

/// Undo moves mail back by the ids a move answered with: another person's
/// moved copy cannot be moved, nor its earlier read state learned, through
/// any folder; the owner's Undo still works afterwards.
#[tokio::test]
async fn undo_cannot_reach_another_persons_moved_mail() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let a_inbox = &a_ids["folderId"];
    let a_folders = a
        .get(&format!(
            "/api/v1/mail/accounts/{}/folders",
            a_ids["accountId"]
        ))
        .await
        .json();
    let a_trash = a_folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "trash")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{a_inbox}/move"),
            &json!({ "messageIds": [a_ids["messageId"]], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let moved = r.json()["results"][0]["movedToMessageId"]
        .as_str()
        .unwrap()
        .to_owned();
    let in_trash = fake.uids("Trash").len();

    let tries = [
        (
            format!("/api/v1/mail/folders/{a_trash}/move"),
            json!({ "messageIds": [moved], "targetFolderId": b_ids["folderId"] }),
        ),
        (
            format!("/api/v1/mail/folders/{a_trash}/move"),
            json!({ "messageIds": [moved], "targetFolderId": a_inbox }),
        ),
        (
            format!("/api/v1/mail/folders/{}/move", b_ids["folderId"]),
            json!({ "messageIds": [moved], "target": "inbox" }),
        ),
        (
            format!("/api/v1/mail/folders/{a_trash}/flags"),
            json!({ "messageIds": [moved], "seen": true }),
        ),
    ];
    for (path, body) in &tries {
        let r = b.post(path, body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path} {body}: {}", r.body);
        assert!(!r.body.contains("wasSeen"), "{}", r.body);
    }
    assert_eq!(fake.uids("Trash").len(), in_trash);

    let r = a
        .post(
            &format!("/api/v1/mail/folders/{a_trash}/move"),
            &json!({ "messageIds": [moved], "targetFolderId": a_inbox }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Review L5 (recheck residual): the checks of the routes with ids in the
/// body run for a caller who has a message of her own, so adding her own
/// message to another person's calendar is tried and reads as not found.
#[tokio::test]
async fn ids_in_the_body_are_checked_for_a_caller_with_mail_of_her_own() {
    let (_fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    assert!(
        own_message(&mut b).await.is_some(),
        "the Add check runs for this caller"
    );
    body_ids_not_found(&mut b, &a_ids).await;
}

/// Export As Calendar File: another person's calendar is the same `404` as
/// none, before the body is read or a download counted; a subscribed
/// calendar is refused (its site publishes its own file); the body is
/// small, and exports count towards the rate limits.
#[tokio::test]
async fn calendar_exports_are_the_owners_never_a_subscription_and_limited() {
    use common::feed_site::{start, FeedSite};
    const DAYS: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Team//EN\r\n\
X-WR-CALNAME:Team Days\r\nBEGIN:VEVENT\r\nUID:fair-1\r\nDTSTAMP:20260101T000000Z\r\n\
DTSTART:20261110T090000Z\r\nDTEND:20261110T120000Z\r\nSUMMARY:Holiday Fair\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";
    let dav = wemailit_core::testing::FakeContacts::start(ADA, ADA_PASSWORD).await;
    let work = dav.add_calendar("work", "Work", None);
    dav.put_event(
        &work,
        "board.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:board\r\n\
DTSTART:20261126T130000Z\r\nSUMMARY:Board\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let site = FeedSite::start(DAYS).await;
    let (_fakes, s) = start(&dav, Some(&site)).await;
    let mut a = s.client();
    assert_eq!(
        a.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    let account = a.first_account().await;
    let sync = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    assert_eq!(
        a.send(Method::POST, &sync, None, &[]).await.status,
        StatusCode::OK
    );
    a.sync_finished(&sync).await;
    let list = a.get("/api/v1/mail/calendars").await.json();
    let work = list["accounts"][0]["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Work")
        .unwrap_or_else(|| panic!("{list}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    a.post(
        &format!("/api/v1/mail/calendars/{work}/shown"),
        &json!({ "shown": true }),
    )
    .await;
    assert_eq!(
        a.send(Method::POST, &sync, None, &[]).await.status,
        StatusCode::OK
    );
    a.sync_finished(&sync).await;
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/calendars/subscriptions"),
            &json!({ "address": site.address() }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "subscribed", "{}", r.body);
    let subscribed = r.json()["calendar"]["id"].as_str().unwrap().to_owned();
    let export = |id: &str| format!("/api/v1/mail/calendars/{id}/export");

    // Ada's own: a file.
    let r = a.post(&export(&work), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["count"], 1, "{}", r.body);
    // Her subscription: refused, nothing in the answer.
    let r = a.post(&export(&subscribed), &json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_action_refused", "{}", r.body);
    assert!(
        !r.body.contains("Holiday Fair") && !r.body.contains("BEGIN:"),
        "{}",
        r.body
    );

    // Bea: Ada's calendar and Ada's subscription are the same 404 as none,
    // also with a body Bea may not send (the calendar is looked up first).
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let none = b.post(&export("987654321"), &json!({})).await;
    assert_eq!(none.status, StatusCode::NOT_FOUND, "{}", none.body);
    for id in [&work, &subscribed] {
        for body in [json!({}), json!({ "spy": true })] {
            let r = b.post(&export(id), &body).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
            assert_eq!(r.body, none.body);
        }
    }

    // The body is small (a few dates): a large one is refused unread.
    let big = json!({ "from": "x".repeat(70 * 1024) });
    let r = a.post(&export(&work), &big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);

    // Exports count: at most 60 a minute (calendar changes and exports,
    // downloads), then 429. Every request counts, so an answer whose
    // download slot is not given back yet (`mail_busy`, two per person) only
    // delays the limit, never hides it.
    let mut limited = None;
    for done in 0..130 {
        let r = a.post(&export(&work), &json!({})).await;
        if r.status == StatusCode::OK {
            continue;
        }
        if r.code() == "mail_busy" {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            continue;
        }
        limited = Some((done, r.status, r.code()));
        break;
    }
    let (done, status, code) = limited.expect("exports are rate limited");
    assert!(done <= 60, "{done} exports before the limit");
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
}

/// The earlier read and flag state a flag change reports (`wasSeen`,
/// `wasFlagged`) is only ever about the caller's own messages: another person
/// who sends someone's message id (moved or not) to the flags route of her own
/// folder gets "not found", learns nothing, and changes nothing.
#[tokio::test]
async fn flag_changes_never_report_another_persons_earlier_state() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let a_inbox = &a_ids["folderId"];
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{a_inbox}/move"),
            &json!({ "messageIds": [a_ids["messageId"]], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let moved = r.json()["results"][0]["movedToMessageId"]
        .as_str()
        .unwrap()
        .to_owned();
    let snapshot = || -> Vec<(&'static str, u32, Option<Vec<String>>)> {
        let mut out = Vec::new();
        for m in ["INBOX", "Trash"] {
            for u in fake.uids(m) {
                out.push((m, u, fake.flags(m, u)));
            }
        }
        out
    };
    let before = snapshot();

    let b_flags = format!("/api/v1/mail/folders/{}/flags", b_ids["folderId"]);
    for id in [moved.as_str(), a_ids["messageId"].as_str()] {
        let r = b
            .post(&b_flags, &json!({ "messageIds": [id], "flagged": true }))
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}: {}", r.body);
        assert!(
            !r.body.contains("wasSeen") && !r.body.contains("wasFlagged"),
            "{}",
            r.body
        );
    }
    // Together with her own message: still refused as a whole.
    let r = b
        .post(
            &b_flags,
            &json!({ "messageIds": [b_ids["messageId"], moved], "seen": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert!(!r.body.contains("wasSeen"), "{}", r.body);
    assert_eq!(snapshot(), before, "nothing changed");
}

/// Tags (design/mockups/tags.html, D22): another person's tag id, in the
/// path or in the body of a tag change on one's own mail, reads exactly like
/// a tag that does not exist; nothing of theirs changes, their list is never
/// shown, and their keywords cannot be adopted from mail one has not got.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn other_peoples_tags_are_not_found() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let r = b
        .post("/api/v1/mail/tags", &json!({ "name": "Secret Project" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let b_tag = r.json()["tagId"].as_str().unwrap().to_owned();
    let b_list = b.get("/api/v1/mail/tags").await.body;

    // A's list does not show it, and A can make a tag of the same name.
    let list = a.get("/api/v1/mail/tags").await.json();
    assert_eq!(list["tags"], json!([]), "{list}");
    let r = a
        .post("/api/v1/mail/tags", &json!({ "name": "Secret Project" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let a_tag = r.json()["tagId"].as_str().unwrap().to_owned();
    assert_ne!(a_tag, b_tag);

    // B's tag in the path: exactly the answer of one that does not exist.
    let paths = [
        (Method::PUT, "", Some(json!({ "name": "Mine Now" }))),
        (Method::GET, "/conversations", None),
        (Method::GET, "/places", None),
        (Method::POST, "/remove", None),
        (Method::POST, "/restore", None),
    ];
    for (method, rest, body) in &paths {
        let foreign = a
            .send(
                method.clone(),
                &format!("/api/v1/mail/tags/{b_tag}{rest}"),
                body.as_ref(),
                &[],
            )
            .await;
        let absent = a
            .send(
                method.clone(),
                &format!("/api/v1/mail/tags/AAAAAAAAAAAAAAAA{rest}"),
                body.as_ref(),
                &[],
            )
            .await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{method} {rest}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{method} {rest}");
    }

    // B's tag in the body of a change of A's own message: the same, and the
    // message keeps its flags (the keyword never reaches the mail server).
    let a_tags = format!("/api/v1/mail/folders/{}/tags", a_ids["folderId"]);
    let uid = fake.uids("INBOX")[0];
    let before = fake.flags("INBOX", uid);
    for add in [true, false] {
        let body =
            |tag: &str| json!({ "messageIds": [a_ids["messageId"]], "tagId": tag, "add": add });
        let foreign = a.post(&a_tags, &body(&b_tag)).await;
        let absent = a.post(&a_tags, &body("AAAAAAAAAAAAAAAA")).await;
        let malformed = a.post(&a_tags, &body("../../x")).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
        assert_eq!(foreign.body, malformed.body);
        assert!(!foreign.body.contains("wasTagged"), "{}", foreign.body);
    }
    assert_eq!(fake.flags("INBOX", uid), before, "nothing changed");
    // A's own tag on B's message (through B's folder): not found either.
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{}/tags", b_ids["folderId"]),
            &json!({ "messageIds": [b_ids["messageId"]], "tagId": a_tag, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fake.flags("INBOX", uid), before, "nothing changed");

    // A keyword only on B's stored mail (B synced after it was set, A did
    // not) is not A's to adopt.
    fake.set_flags("INBOX", uid, &["bearsonly"]);
    let sync = format!("/api/v1/mail/accounts/{}/sync", b_ids["accountId"]);
    let r = b.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let found = b.get("/api/v1/mail/tags").await.json();
    assert_eq!(found["found"][0]["keyword"], "bearsonly", "{found}");
    let r = a
        .post(
            "/api/v1/mail/tags/adopt",
            &json!({ "keyword": "bearsonly" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "not_found", "{}", r.body);

    // B's list is as it was (found aside, which follows B's mail).
    let after = b.get("/api/v1/mail/tags").await.json();
    let earlier: Value = serde_json::from_str(&b_list).unwrap();
    assert_eq!(after["tags"], earlier["tags"]);
    assert_eq!(after["recentlyRemoved"], json!([]));
}

/// Saved searches (design/mockups/search.html D24): another person's saved
/// search in the path, or their account or folder in the query of one's own,
/// reads exactly like one that does not exist; their list is never shown
/// and nothing of theirs changes.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn other_peoples_saved_searches_are_not_found() {
    const SAVED: &str = "/api/v1/mail/saved-searches";
    let (_fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let r = b
        .post(
            SAVED,
            &json!({ "name": "Secret", "query": { "text": "private", "scope": "folder",
                "accountId": b_ids["accountId"], "folderId": b_ids["folderId"] } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let b_saved = r.json()["id"].as_str().unwrap().to_owned();
    let b_list = b.get(SAVED).await.body;

    // A's list does not show it.
    let list = a.get(SAVED).await.json();
    assert_eq!((&list["items"], &list["removed"]), (&json!([]), &json!([])));

    // B's saved search in the path.
    let paths = [
        (Method::PUT, "", Some(json!({ "name": "Mine Now" }))),
        (Method::POST, "/remove", None),
        (Method::POST, "/restore", None),
    ];
    for (method, rest, body) in &paths {
        let foreign = a
            .send(
                method.clone(),
                &format!("{SAVED}/{b_saved}{rest}"),
                body.as_ref(),
                &[],
            )
            .await;
        let absent = a
            .send(
                method.clone(),
                &format!("{SAVED}/987654321{rest}"),
                body.as_ref(),
                &[],
            )
            .await;
        let malformed = a
            .send(
                method.clone(),
                &format!("{SAVED}/abc{rest}"),
                body.as_ref(),
                &[],
            )
            .await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{method} {rest}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{method} {rest}");
        assert_eq!(foreign.body, malformed.body, "{method} {rest}");
    }

    // B's account or folder in the query of A's own (new or changed).
    let r = a
        .post(SAVED, &json!({ "name": "Mine", "query": { "text": "x" } }))
        .await;
    let a_saved = r.json()["id"].as_str().unwrap().to_owned();
    let queries: [SavedQueryOf; 4] = [
        |_, them| json!({ "scope": "account", "accountId": them["accountId"] }),
        |_, them| {
            json!({ "scope": "folder", "accountId": them["accountId"],
                "folderId": them["folderId"] })
        },
        |me, them| {
            json!({ "scope": "folder", "accountId": me["accountId"],
                "folderId": them["folderId"] })
        },
        |_, them| json!({ "folders": [them["folderId"]] }),
    ];
    let missing: HashMap<&'static str, String> =
        b_ids.keys().map(|k| (*k, "987654321".to_owned())).collect();
    for query in queries {
        for (method, path) in [
            (Method::POST, SAVED.to_owned()),
            (Method::PUT, format!("{SAVED}/{a_saved}")),
        ] {
            let body = |them| json!({ "name": "Spy", "query": query(&a_ids, them) });
            let foreign = a
                .send(method.clone(), &path, Some(&body(&b_ids)), &[])
                .await;
            let absent = a
                .send(method.clone(), &path, Some(&body(&missing)), &[])
                .await;
            assert_eq!(
                foreign.status,
                StatusCode::NOT_FOUND,
                "{method} {}: {}",
                body(&b_ids),
                foreign.body
            );
            assert_eq!(foreign.body, absent.body, "{method} {}", body(&b_ids));
        }
    }
    // A's own is as A saved it; B's list is as it was.
    let mine = a.get(SAVED).await.json();
    assert_eq!(mine["items"].as_array().map(Vec::len), Some(1), "{mine}");
    assert_eq!(mine["items"][0]["name"], "Mine");
    assert_eq!(b.get(SAVED).await.body, b_list);
}

/// The Read-Only Folder state (tags.html): whether another person's folder
/// is read-only is never told. Their folder's tag rules and a tag change
/// through it are the same 404 as a folder that does not exist, never
/// `folder_read_only`; one's own read-only folder answers `folder_read_only`
/// with WeMailIt's fixed wording only (no mail server text).
#[tokio::test]
async fn whether_another_persons_folder_is_read_only_is_not_told() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let r = a
        .post("/api/v1/mail/tags", &json!({ "name": "Legal" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let a_tag = r.json()["tagId"].as_str().unwrap().to_owned();

    // B's Inbox is read-only, and B's sync has seen it.
    fake.set_mailbox_read_only("INBOX", true);
    let sync = format!("/api/v1/mail/accounts/{}/sync", b_ids["accountId"]);
    let r = b.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let b_rules = format!("/api/v1/mail/folders/{}/tag-rules", b_ids["folderId"]);
    assert_eq!(b.get(&b_rules).await.json()["readOnly"], true);

    let foreign = a.get(&b_rules).await;
    let absent = a.get("/api/v1/mail/folders/987654321/tag-rules").await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    let body = json!({ "messageIds": [b_ids["messageId"]], "tagId": a_tag, "add": true });
    let foreign = a
        .post(
            &format!("/api/v1/mail/folders/{}/tags", b_ids["folderId"]),
            &body,
        )
        .await;
    let absent = a.post("/api/v1/mail/folders/987654321/tags", &body).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    assert!(!foreign.body.contains("read"), "{}", foreign.body);

    // A's own Inbox (read-only for A too): the fixed refusal.
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{}/tags", a_ids["folderId"]),
            &json!({ "messageIds": [a_ids["messageId"]], "tagId": a_tag, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["code"], "folder_read_only", "{}", r.body);
    assert_eq!(
        r.json()["message"],
        "This folder is read-only, so tags cannot be changed here."
    );
    assert!(!r.body.contains("READ-ONLY"), "{}", r.body);
}

/// Search On The Mail Server (review L4): what a person types never becomes
/// IMAP syntax. Line breaks and other control characters are refused before
/// the mail server is reached; a quote goes out escaped inside a quoted
/// string; text outside ASCII goes out as a counted literal, never inline.
#[tokio::test]
async fn server_search_text_never_becomes_imap_syntax() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap().to_owned();
    let server = "/api/v1/mail/search/server";

    let logins = fake.logins();
    let searches = fake.commands_starting("UID SEARCH").len();
    for (field, bad) in [
        ("q", "plan\r\nA1 DELETE INBOX"),
        ("q", "plan\nA1 LOGOUT"),
        ("q", "plan\rx"),
        ("q", "plan\u{0}x"),
        ("from", "a\r\nA1 DELETE INBOX"),
        ("sentTo", "b\nx"),
        // A line break inside the text (one at the end is trimmed away).
        ("subject", "c\r\nA1 LOGOUT"),
    ] {
        let mut body = json!({ "accountId": account, "q": "plan" });
        body[field] = json!(bad);
        let r = c.post(server, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field} {bad:?}: {}",
            r.body
        );
        assert_eq!(r.json()["fields"][0]["field"], field, "{}", r.body);
    }
    assert_eq!(fake.logins(), logins, "refused before any connection");
    assert_eq!(fake.commands_starting("UID SEARCH").len(), searches);

    // A quote and command words: one escaped quoted string.
    let r = c
        .post(
            server,
            &json!({ "accountId": account, "q": "x\" OR ALL {5}" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["matched"], 0, "{}", r.body);
    let sent = fake.commands_starting("UID SEARCH");
    let last = sent.last().unwrap();
    assert!(last.contains("\"x\\\"\""), "{last}");
    assert!(
        last.contains("\"OR\"") && last.contains("\"ALL\""),
        "{last}"
    );
    assert!(last.contains("\"{5}\""), "{last}");
    assert!(!last.contains('\r') && !last.contains('\n'), "{last}");

    // Text outside ASCII: CHARSET UTF-8 and a counted literal.
    let r = c
        .post(server, &json!({ "accountId": account, "q": "grüße" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let sent = fake.commands_starting("UID SEARCH");
    let last = sent.last().unwrap();
    assert!(last.contains("CHARSET UTF-8"), "{last}");
    assert!(last.contains("\u{0}LIT7\u{0}grüße"), "{last:?}");
    assert!(!last.contains("\"grüße\""), "{last}");
}
