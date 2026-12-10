//! Mailbox Login and the mail routes, against the engine's fake IMAP server over
//! TLS (see `common/mailfake.rs`).

mod common;

use std::collections::HashMap;

use axum::http::{Method, StatusCode};
use common::feed_site::{self, FeedSite};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::json;
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};
use wemailit_server::api::{routes, Access};

/// The search route (`POST`, the words in the JSON body).
const SEARCH: &str = "/api/v1/mail/search";

/// Search On The Mail Server.
const SERVER_SEARCH: &str = "/api/v1/mail/search/server";
const SERVER_OPEN: &str = "/api/v1/mail/search/server/open";

/// The saved searches.
const SAVED: &str = "/api/v1/mail/saved-searches";

/// A request body made from a set of ids.
type IdsBody = fn(&HashMap<&'static str, String>) -> serde_json::Value;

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

/// The ids a person can see: account, INBOX folder, first conversation, its first
/// message, keyed by the route parameter names.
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
        // Sends are found by their idempotency key; this one is the person's
        // only once they send with it.
        ("idempotencyKey", format!("send-key-{account}")),
        ("accountId", account),
        ("folderId", inbox),
        ("conversationId", conversation),
        ("messageId", message),
        // The message's first attachment (every test mailbox's message has one).
        ("index", "0".to_owned()),
    ])
}

/// Syncs the contacts of `account` and returns the id of the first one.
async fn contact_of(c: &mut Client<'_>, account: &str) -> String {
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/contacts/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Under load a sync can take a while: up to 30 s, and it must have finished.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let sync = loop {
        let sync = c
            .get(&format!("/api/v1/mail/accounts/{account}/contacts/sync"))
            .await
            .json();
        if sync["state"] == "finished" {
            break sync;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the contacts sync did not finish: {sync}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    // The whole view on failure (outcome, complete, contacts stored), so a
    // failure here says which step came up short.
    assert_eq!(sync["outcome"], "synced", "{sync}");
    assert_eq!(sync["complete"], true, "{sync}");
    assert!(sync["contacts"].as_u64().unwrap_or(0) > 0, "{sync}");
    let page = c.post("/api/v1/mail/contacts/query", &json!({})).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    page.json()["items"][0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no contact after the sync {sync}: {}", page.body))
        .to_owned()
}

/// The id of the first address book of the first account (after a contacts
/// sync, see [`contact_of`]).
async fn book_of(c: &mut Client<'_>) -> String {
    let books = c.get("/api/v1/mail/address-books").await;
    assert_eq!(books.status, StatusCode::OK, "{}", books.body);
    books.json()["accounts"][0]["books"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The body of a change to the contact `id` that the mail server accepts:
/// its revision and fields as read, with a job title added.
async fn change_of(c: &mut Client<'_>, id: &str) -> serde_json::Value {
    let view = c.get(&format!("/api/v1/mail/contacts/{id}")).await;
    assert_eq!(view.status, StatusCode::OK, "{}", view.body);
    let view = view.json();
    assert_eq!(view["editable"], true, "{view}");
    let mut fields = view["fields"].clone();
    fields["title"] = json!("Treasurer");
    json!({ "revision": view["revision"], "base": view["fields"], "fields": fields })
}

/// Syncs the calendars of `account` and returns the ids of its first
/// calendar and of the first event of the week of 6 January 2025.
async fn calendar_of(c: &mut Client<'_>, account: &str) -> (String, String) {
    let path = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    let r = c.send(Method::POST, &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Under load a sync can take a while: up to 30 s, and it must have finished.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let sync = c.get(&path).await.json();
        if sync["state"] == "finished" {
            assert_eq!(sync["outcome"], "synced", "{sync}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the calendar sync did not finish: {sync}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let list = c.get("/api/v1/mail/calendars").await.json();
    let calendar = list["accounts"][0]["calendars"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let range = c
        .get("/api/v1/mail/calendars/events?from=1736121600&to=1736726400&timeZone=UTC")
        .await;
    assert_eq!(range.status, StatusCode::OK, "{}", range.body);
    let event = range.json()["occurrences"][0]["eventId"]
        .as_str()
        .unwrap()
        .to_owned();
    (calendar, event)
}

/// The id of the first contact the contacts query finds for `email` exactly.
async fn contact_with(c: &mut Client<'_>, email: &str) -> String {
    let page = c
        .post("/api/v1/mail/contacts/query", &json!({ "limit": 50 }))
        .await
        .json();
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["email"] == email)
        .unwrap_or_else(|| panic!("{email}: {page}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A merge of the person's: Daniel's company copied into Dan (Copy Details
/// Into, so only Dan changes). Returns its id.
async fn merge_of(c: &mut Client<'_>) -> String {
    let dan = contact_with(c, "dan@example.net").await;
    let daniel = contact_with(c, "Dan@example.net").await;
    let preview = c
        .post(
            "/api/v1/mail/contact-merges/preview",
            &json!({ "contactIds": [dan, daniel] }),
        )
        .await
        .json();
    let revisions: Vec<serde_json::Value> = preview["sides"]
        .as_array()
        .unwrap_or_else(|| panic!("{preview}"))
        .iter()
        .map(|s| json!({ "contactId": s["contact"]["summary"]["id"], "revision": s["contact"]["revision"] }))
        .collect();
    let r = c
        .post(
            "/api/v1/mail/contact-merges",
            &json!({ "keepId": dan, "otherIds": [daniel], "revisions": revisions,
                     "choices": { "companyId": daniel }, "copyOnly": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "merged", "{}", r.body);
    r.json()["mergeId"].as_str().unwrap().to_owned()
}

/// Splits the person's weekly series (calendar at `work` of `service`) at
/// its second day while the original's end gets no answer; returns the id
/// of the open move that leaves.
async fn open_split_of(c: &mut Client<'_>, service: &FakeContacts, work: &str) -> String {
    let range = c
        .get("/api/v1/mail/calendars/events?from=1736726400&to=1737331200&timeZone=UTC")
        .await
        .json();
    let o = range["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["summary"] == "Weekly")
        .unwrap_or_else(|| panic!("{range}"))
        .clone();
    let id = o["eventId"].as_str().unwrap().to_owned();
    let first: i64 = o["key"]
        .as_str()
        .unwrap()
        .split_once('@')
        .unwrap()
        .1
        .parse()
        .unwrap();
    let editor = c
        .get(&format!("/api/v1/mail/calendars/events/{id}/editor"))
        .await
        .json();
    let mut later = editor["fields"].clone();
    later["startDate"] = json!("2025-01-20");
    later["endDate"] = json!("2025-01-20");
    later["startTime"] = json!("10:00");
    later["endTime"] = json!("10:30");
    service.fail_writes_to(&format!("{work}weekly.ics"));
    let r = c
        .post(
            &format!("/api/v1/mail/calendars/events/{id}/split"),
            &json!({ "occurrence": first + 7 * 86_400, "revision": editor["revision"],
                     "base": editor["fields"], "fields": later }),
        )
        .await;
    service.answer_writes();
    assert_eq!(r.json()["outcome"], "half_done", "{}", r.body);
    r.json()["transfer"]["id"].as_str().unwrap().to_owned()
}

/// The Archive folder of `account` and its first message (a message the
/// test put there after the sign-in; synced first).
async fn archive_message(c: &mut Client<'_>, account: &str) -> (String, String) {
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let archive = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "Archive")
        .unwrap_or_else(|| panic!("{folders}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let r = c
            .send(
                Method::POST,
                &format!("/api/v1/mail/folders/{archive}/sync"),
                None,
                &[],
            )
            .await;
        assert!(r.status.is_success(), "{}", r.body);
        let page = c
            .get(&format!("/api/v1/mail/folders/{archive}/conversations"))
            .await
            .json();
        if let Some(conversation) = page["items"][0]["id"].as_str() {
            let conv = c
                .get(&format!("/api/v1/mail/conversations/{conversation}"))
                .await
                .json();
            let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
            return (archive, message);
        }
        assert!(std::time::Instant::now() < deadline, "{page}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Now, in Unix seconds.
fn unix_now() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    i64::try_from(secs).unwrap()
}

/// The route-table path with each `{param}` replaced by `ids[param]`.
fn fill(path: &str, ids: &HashMap<&'static str, String>) -> String {
    let mut out = String::from("/api/v1");
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').unwrap() + open;
        let name = &rest[open + 1..close];
        let value = ids
            .get(name)
            .unwrap_or_else(|| panic!("no test id for the route parameter {name:?}: add one"));
        out.push_str(value);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

#[tokio::test]
async fn mailbox_login_signs_in_adds_the_mailbox_and_shows_its_mail() {
    let (fake, s) = mailfake::start().await;
    let methods = s.client().get("/api/v1/auth/methods").await.json();
    assert_eq!(methods["mailboxLogin"]["available"], true);

    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let me = c.get("/api/v1/auth/session").await.json();
    assert_eq!(me["user"]["email"], ADA);
    assert_eq!(me["user"]["role"], "user");

    let accounts = c.get("/api/v1/mail/accounts").await.json();
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    assert_eq!(accounts[0]["email"], ADA);
    let ids = ids_of(&mut c).await;
    let conv = c
        .get(&fill("/mail/conversations/{conversationId}", &ids))
        .await
        .json();
    assert_eq!(conv["messages"][0]["subject"], "Quarterly Numbers");
    // The marks of a reply or forward: not set on a fresh message; no tags.
    assert_eq!(
        conv["messages"][0]["flags"],
        json!({ "seen": false, "answered": false, "flagged": false, "draft": false,
            "forwarded": false, "keywords": [] }),
        "{conv}"
    );
    let page = c
        .get(&fill("/mail/folders/{folderId}/conversations", &ids))
        .await
        .json();
    assert_eq!(
        (
            &page["items"][0]["answered"],
            &page["items"][0]["forwarded"]
        ),
        (&json!(false), &json!(false)),
        "{page}"
    );
    let body = c.get(&fill("/mail/messages/{messageId}/body", &ids)).await;
    assert_eq!(body.status, StatusCode::OK, "{}", body.body);
    let body = body.json();
    assert_eq!(
        body["text"].as_str().unwrap().trim_end(),
        "Hello, the numbers are attached."
    );
    assert_eq!(body["hasHtml"], false);
    assert!(body["html"].is_null(), "no HTML part, no HTML status");
    assert!(body.get("htmlSource").is_none() && !body.to_string().contains("<p"));

    // Paging is validated.
    let r = c
        .get(&format!(
            "{}?limit=0",
            fill("/mail/folders/{folderId}/conversations", &ids)
        ))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Logged in to the fake: the check at sign-in, the engine's own check when
    // adding the account, then sync and body download.
    assert!(fake.logins() >= 3);
}

/// User A gets the same 404 as for a missing id on every mail route that takes an
/// id, for each of user B's ids. Driven by the route table: a new mail route is
/// covered automatically, and a new kind of id fails until the test knows it.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one sweep over every route, read top to bottom
async fn other_peoples_ids_are_not_found_on_every_mail_route() {
    // Bea has one contact (the contacts service accepts her only).
    let contacts = FakeContacts::start(BEA, BEA_PASSWORD).await;
    let book = contacts.add_book("personal", "Personal");
    contacts.put_card(
        &book,
        "cy.vcf",
        b"BEGIN:VCARD
VERSION:3.0
FN:Cy Park
EMAIL:cy@example.net
END:VCARD
",
    );
    // Two more that are the same person (one address, case aside), for a
    // merge of B's; after Cy by name, so Cy stays the first contact.
    contacts.put_card(
        &book,
        "dan.vcf",
        b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:dan-1\r\nFN:Dan Rowe\r\nEMAIL:dan@example.net\r\nEND:VCARD\r\n",
    );
    contacts.put_card(
        &book,
        "daniel.vcf",
        b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:dan-2\r\nFN:Daniel Rowe\r\nORG:Northwind\r\nEMAIL:Dan@example.net\r\nEND:VCARD\r\n",
    );
    // ... and one event (the same service is her calendar service).
    let work = contacts.add_calendar("work", "Work", None);
    contacts.put_event(
        &work,
        "board.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:board\r\nDTSTART:20250106T100000Z\r\nDTEND:20250106T110000Z\r\nSUMMARY:Board\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    // A weekly series from the week after, for a split of B's left open.
    contacts.put_event(
        &work,
        "weekly.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:weekly\r\nDTSTART:20250113T090000Z\r\nDTEND:20250113T093000Z\r\nRRULE:FREQ=WEEKLY\r\nSUMMARY:Weekly\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    // ... and a calendar on a site of her own she subscribes to.
    let site = FeedSite::start(
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Club\r\nBEGIN:VEVENT\r\nUID:club-1\r\nDTSTART:20261110T180000Z\r\nDTEND:20261110T190000Z\r\nSUMMARY:Club Night\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    )
    .await;
    let (fakes, s) = feed_site::start(&contacts, Some(&site)).await;
    // A message in Archive, for a snooze of B's (Inbox's message is moved
    // by the last routes of the sweep).
    fakes.imap.add_message(
        "Archive",
        "<later@example.org>",
        "Later Reading",
        "Read me later.",
    );
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let mut b_ids = ids_of(&mut b).await;
    b_ids.insert("contactId", contact_of(&mut b, &b_ids["accountId"]).await);
    b_ids.insert("bookId", book_of(&mut b).await);
    // A merge of B's (Copy Details Into Dan: Cy is not touched).
    b_ids.insert("mergeId", merge_of(&mut b).await);
    // A list of B's, made in B's book.
    let r = b
        .post(
            &fill("/mail/address-books/{bookId}/lists", &b_ids),
            &json!({ "name": "Board Members", "members": [{ "address": "cy@example.net" }] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let list = r.json()["contact"]["summary"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    b_ids.insert("listId", list);
    let change = change_of(&mut b, &b_ids["contactId"]).await;
    let (calendar, event) = calendar_of(&mut b, &b_ids["accountId"]).await;
    b_ids.insert("calendarId", calendar);
    b_ids.insert("eventId", event);
    // A calendar file B read for an import into B's calendar (kept for B
    // only; nothing is written until B imports).
    let read = b
        .send_bytes(
            Method::POST,
            &fill("/mail/calendars/{calendarId}/import", &b_ids),
            Some((
                "text/calendar",
                b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:lunch-1\r\nDTSTART:20250108T120000Z\r\nSUMMARY:Lunch\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".to_vec(),
            )),
            &[("x-file-name", "a.ics")],
        )
        .await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    b_ids.insert("token", read.json()["token"].as_str().unwrap().to_owned());
    // An open split of B's weekly series: the original's end gets no answer.
    b_ids.insert("transferId", open_split_of(&mut b, &contacts, &work).await);
    // The open moves (a route without ids) list only one's own: B's open
    // split is B's, never A's.
    let open = b.get("/api/v1/mail/calendars/transfers").await.json();
    assert_eq!(open["transfers"].as_array().unwrap().len(), 1, "{open}");
    let open = a.get("/api/v1/mail/calendars/transfers").await;
    assert_eq!(open.status, StatusCode::OK, "{}", open.body);
    assert_eq!(open.json()["transfers"], json!([]), "{}", open.body);
    // B trusts no sender: an id that would be one (see tests/pictures.rs for
    // a sender another person really trusts).
    b_ids.insert("senderId", "1".to_owned());
    // A tag on B's list (tests/tags.rs covers the list in full).
    let r = b
        .post("/api/v1/mail/tags", &json!({ "name": "Finance" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert("tagId", r.json()["tagId"].as_str().unwrap().to_owned());
    // A saved search of B's, naming B's folder (tests/mail_security.rs covers
    // ids in its body).
    let r = b
        .post(
            "/api/v1/mail/saved-searches",
            &json!({ "name": "Numbers", "query": { "text": "numbers",
                "scope": "folder", "accountId": b_ids["accountId"],
                "folderId": b_ids["folderId"] } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert("savedSearchId", r.json()["id"].as_str().unwrap().to_owned());
    // B's signature, and B's template with a file (tests/signatures.rs
    // covers them in full).
    let r = b
        .post(
            "/api/v1/mail/signatures",
            &json!({ "name": "Work", "format": "rich", "body": "<p>B</p>" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert(
        "signatureId",
        r.json()["signature"]["id"].as_str().unwrap().to_owned(),
    );
    let r = b
        .post(
            "/api/v1/mail/templates",
            &json!({ "name": "Plan", "html": "<p>B</p>",
                "files": [{ "filename": "a.pdf", "contentType": "application/pdf",
                    "contentBase64": "JVBERg==" }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert(
        "templateId",
        r.json()["template"]["id"].as_str().unwrap().to_owned(),
    );
    b_ids.insert(
        "fileId",
        r.json()["template"]["files"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    // B's scheduled messages, one of them for Send Now (sent then), and B's
    // snooze of the message in Archive (tests/later.rs covers them in full).
    let now = unix_now();
    let schedule = |subject: &str| {
        json!({ "draft": { "to": [{ "address": BEA }], "subject": subject, "text": "Later." },
            "sendAt": now + 3600, "timeZone": "UTC" })
    };
    let scheduled = fill("/mail/accounts/{accountId}/scheduled", &b_ids);
    let r = b.post(&scheduled, &schedule("Later")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert(
        "scheduledId",
        r.json()["item"]["id"].as_str().unwrap().to_owned(),
    );
    let r = b.post(&scheduled, &schedule("Sooner")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let b_send_now_ids: HashMap<&'static str, String> = HashMap::from([(
        "scheduledId",
        r.json()["item"]["id"].as_str().unwrap().to_owned(),
    )]);
    let r = b
        .put(
            &fill("/mail/accounts/{accountId}/snoozed-folder", &b_ids),
            &json!({ "create": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let snoozed_folder = r.json()["folderId"].as_str().unwrap().to_owned();
    let (archive, later) = archive_message(&mut b, &b_ids["accountId"]).await;
    let r = b
        .post(
            &format!("/api/v1/mail/folders/{archive}/snooze"),
            &json!({ "messageIds": [later], "wakeAt": now + 3600, "timeZone": "UTC" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert(
        "snoozeId",
        r.json()["snoozed"][0]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{}", r.body))
            .to_owned(),
    );
    // B's event as the editor opens it: the revision and fields B's own
    // change is made over.
    let editor = b
        .get(&fill("/mail/calendars/events/{eventId}/editor", &b_ids))
        .await
        .json();
    assert_eq!(editor["editable"], true, "{editor}");
    let mut event_fields = editor["fields"].clone();
    event_fields["location"] = json!("Room 4");
    // The occurrence of B's event, for a split of it (tests/calendar_write.rs
    // covers splits done).
    let range = b
        .get("/api/v1/mail/calendars/events?from=1736121600&to=1736726400&timeZone=UTC")
        .await
        .json();
    let board_at: i64 = range["occurrences"][0]["key"]
        .as_str()
        .unwrap()
        .split_once('@')
        .unwrap()
        .1
        .parse()
        .unwrap();
    // B's subscription (read from B's site): the subscription routes name it.
    let subscribed = b
        .post(
            &fill("/mail/accounts/{accountId}/calendars/subscriptions", &b_ids),
            &json!({ "address": site.address() }),
        )
        .await;
    assert_eq!(
        subscribed.json()["outcome"],
        "subscribed",
        "{}",
        subscribed.body
    );
    let mut b_subscription_ids = b_ids.clone();
    b_subscription_ids.insert(
        "calendarId",
        subscribed.json()["calendar"]["id"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    // A change of B's list, for its Undo (good for two minutes: made last).
    let r = b
        .put(
            &fill("/mail/lists/{listId}", &b_ids),
            &json!({ "add": [{ "address": "dee@example.net" }] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let undo = r.json()["undoId"].as_str().unwrap().to_owned();
    b_ids.insert("changeId", undo);
    // The body each route needs for the owner's own request to succeed. B's send
    // below makes B's idempotency key known (the send route comes before the
    // sent-copy route in the table). The flag and move routes come last, so B's
    // message is moved to Trash only after every other route has been checked.
    // B's contact is changed (over the revision read above) only by B's own
    // request, after A's were refused, and copied into B's own address book.
    // B's event is changed the same way (over the revision read above); B's
    // delete carries a revision that is not the event's, so it ends
    // `changed` and the event stays.
    let body_for = |method: &Method, path: &str| -> Option<serde_json::Value> {
        if path == "/mail/accounts/{accountId}/scheduled" {
            Some(schedule("Later again"))
        } else if path == "/mail/scheduled/{scheduledId}/time" {
            Some(json!({ "sendAt": now + 7200, "timeZone": "UTC" }))
        } else if path == "/mail/folders/{folderId}/snooze" {
            // A time already passed: B's own is refused before anything
            // moves (B's message in the Inbox stays for the routes after).
            Some(json!({ "messageIds": [b_ids["messageId"]], "wakeAt": 1 }))
        } else if path == "/mail/snoozed/{snoozeId}/time" {
            Some(json!({ "wakeAt": now + 7200, "timeZone": "UTC" }))
        } else if method == Method::PUT && path == "/mail/accounts/{accountId}/snoozed-folder" {
            Some(json!({ "folderId": snoozed_folder }))
        } else if path == "/mail/calendars/{calendarId}/events" {
            Some(json!({ "fields": {
                "summary": "Planning",
                "startDate": "2025-01-07", "startTime": "10:00",
                "endDate": "2025-01-07", "endTime": "11:00",
                "startZone": "UTC", "endZone": "UTC",
                "repeat": { "kind": "none" } } }))
        } else if path == "/mail/accounts/{accountId}/calendars/subscriptions" {
            // Not https: refused before anything is fetched.
            Some(json!({ "address": "http://calendar.example.net/holidays.ics" }))
        } else if method == Method::PUT && path == "/mail/calendars/{calendarId}/subscription" {
            Some(json!({ "name": "Spy" }))
        } else if path == "/mail/calendars/imports/{token}/preview" {
            Some(json!({ "calendarId": b_ids["calendarId"] }))
        } else if path == "/mail/calendars/imports/{token}/events" {
            // An identity not in the file: nothing is written.
            Some(json!({ "calendarId": b_ids["calendarId"], "uids": ["not-in-the-file"] }))
        } else if method == Method::PUT && path == "/mail/calendars/events/{eventId}" {
            Some(
                json!({ "revision": editor["revision"], "base": editor["fields"],
                "fields": event_fields }),
            )
        } else if path == "/mail/calendars/events/{eventId}/delete" {
            Some(json!({ "revision": "\"not-the-event's\"", "series": true }))
        } else if path == "/mail/calendars/events/{eventId}/split" {
            Some(
                json!({ "occurrence": board_at, "revision": editor["revision"],
                "base": editor["fields"], "fields": event_fields }),
            )
        } else if path == "/mail/calendars/{calendarId}/free-busy" {
            // B's busy times, asked through B's own calendar.
            Some(
                json!({ "people": ["lee@example.org"], "from": 1_736_121_600,
                "to": 1_736_208_000 }),
            )
        } else if path == "/mail/calendars/{calendarId}/export" {
            // Every event of B's calendar.
            Some(json!({}))
        } else if path == "/mail/calendars/transfers/{transferId}" {
            // B's open split is left as it is (forgotten).
            Some(json!({ "choice": "keep_both" }))
        } else if path == "/mail/address-books/{bookId}/lists" {
            Some(json!({ "name": "Readers", "members": [] }))
        } else if method == Method::PUT && path == "/mail/lists/{listId}" {
            Some(json!({ "add": [{ "address": "eve@example.net" }] }))
        } else if path == "/mail/lists/{listId}/copy" {
            Some(json!({ "bookId": b_ids["bookId"] }))
        } else if path == "/mail/calendars/events/{eventId}/transfer" {
            // B's own calendar, the one the event is in: refused once both
            // ids are found to be B's.
            Some(json!({ "calendarId": b_ids["calendarId"], "mode": "copy" }))
        } else if path == "/mail/calendars/events/{eventId}/answer" {
            // Answer As chosen (review M1): still another person's event.
            Some(
                json!({ "answer": "accepted", "revision": editor["revision"],
                "answerAsSelf": true }),
            )
        } else if path == "/mail/messages/{messageId}/invitation/answer" {
            Some(json!({ "answer": "accepted" }))
        } else if path == "/mail/messages/{messageId}/invitation/add" {
            // B's own calendar: the message is looked up first.
            Some(json!({ "calendarId": b_ids["calendarId"] }))
        } else if path.starts_with("/mail/messages/{messageId}/invitation/") {
            Some(json!({ "revision": "\"not-the-event's\"" }))
        } else if path.ends_with("/{bookId}/contacts") {
            Some(json!({ "fields": { "given": "Dee", "family": "Hart",
                "emails": [{ "label": { "kind": "home" }, "value": "dee@example.net" }] } }))
        } else if method == Method::PUT && path == "/mail/contacts/{contactId}" {
            Some(change.clone())
        } else if path.ends_with("/{contactId}/copy") {
            Some(json!({ "bookId": b_ids["bookId"] }))
        } else if path.ends_with("/filters/apply") {
            // Count only: nothing of B's mail changes.
            Some(json!({ "mode": "count", "rule": {
                "id": "r1", "name": "Read", "enabled": true, "match": "all",
                "conditions": [{ "field": "subject", "op": "contains", "value": "x" }],
                "actions": [{ "action": "mark_read" }], "stop": false } }))
        } else if path.ends_with("/filters") {
            (method == Method::PUT).then(|| json!({ "version": "none", "rules": [] }))
        } else if path.ends_with("/vacation") {
            (method == Method::PUT).then(|| {
                json!({ "version": "none", "timeZone": null, "vacation": {
                    "enabled": false, "startDate": null, "endDate": null,
                    "subject": "", "message": "", "days": 7, "addresses": [] } })
            })
        } else if path.ends_with("/draft/choose") {
            // Not a draft id: refused once the copy is found to be B's.
            Some(json!({ "draftId": "not-a-draft-id",
                "otherCopyId": b_ids["messageId"], "keep": "mine" }))
        } else if path.ends_with("/draft/save-to-sent") {
            Some(json!({ "idempotencyKey": "sts-route-sweep" }))
        } else if path.ends_with("/drafts-folder") {
            // B has a Drafts folder: nothing is made.
            (method == Method::POST).then(|| json!({ "action": "create" }))
        } else if path.ends_with("/drafts") {
            Some(json!({ "subject": "Not yet", "text": "Half a thought." }))
        } else if path.ends_with("/send") {
            Some(
                json!({ "idempotencyKey": b_ids["idempotencyKey"], "to": [{ "address": BEA }],
                "subject": "To myself", "text": "Hello." }),
            )
        } else if path.ends_with("/shown") {
            Some(json!({ "shown": true }))
        } else if path == "/mail/tags/{tagId}" {
            Some(json!({ "color": "blue" }))
        } else if path == "/mail/saved-searches/{savedSearchId}" {
            Some(json!({ "name": "Bills" }))
        } else if method == Method::PUT && path == "/mail/signatures/{signatureId}" {
            Some(json!({ "name": "Work", "format": "plain", "body": "B" }))
        } else if method == Method::PUT && path == "/mail/templates/{templateId}" {
            // B's own file kept: the file route after it still finds it.
            Some(json!({ "name": "Plan", "html": "<p>B</p>", "keptFiles": [b_ids["fileId"]] }))
        } else if path == "/mail/folders/{folderId}/tags" {
            // B's own tag on B's message (before it is moved to Trash).
            Some(
                json!({ "messageIds": [b_ids["messageId"]], "tagId": b_ids["tagId"], "add": true }),
            )
        } else if path.ends_with("/flags") {
            Some(json!({ "messageIds": [b_ids["messageId"]], "seen": true }))
        } else if path.ends_with("/move") {
            Some(json!({ "messageIds": [b_ids["messageId"]], "target": "trash" }))
        } else {
            None
        }
    };
    for (k, v) in a_ids.iter().filter(|(k, _)| **k != "index") {
        assert_ne!(v, &b_ids[k], "{k}: the two people must have different ids");
    }
    // A draft of B's, for the route that opens one (B's message in the Inbox
    // is not a draft: B gets 404 for it too).
    let saved = b
        .post(
            &format!("/api/v1/mail/accounts/{}/drafts", b_ids["accountId"]),
            &json!({ "to": [{ "address": BEA }], "subject": "Plans", "text": "Draft." }),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let mut b_draft_ids = b_ids.clone();
    b_draft_ids.insert(
        "messageId",
        saved.json()["messageId"].as_str().unwrap().to_owned(),
    );
    let ids_for = |path: &str| {
        if path.starts_with("/mail/messages/{messageId}/draft") {
            &b_draft_ids
        } else if path.starts_with("/mail/calendars/{calendarId}/subscription") {
            &b_subscription_ids
        } else if path.ends_with("/send-now") {
            &b_send_now_ids
        } else {
            &b_ids
        }
    };
    let missing: HashMap<&'static str, String> =
        b_ids.keys().map(|k| (*k, "987654321".to_owned())).collect();
    let malformed: HashMap<&'static str, String> =
        b_ids.keys().map(|k| (*k, "abc".to_owned())).collect();

    let (_, table) = routes(&s.state);
    let mail_routes: Vec<_> = table.iter().filter(|r| r.access == Access::Mail).collect();
    let mut checked = 0;
    for r in &mail_routes {
        if !r.path.contains('{') {
            continue;
        }
        let body = body_for(&r.method, r.path);
        let b_ids = ids_for(r.path);
        let foreign = a
            .send(r.method.clone(), &fill(r.path, b_ids), body.as_ref(), &[])
            .await;
        let absent = a
            .send(
                r.method.clone(),
                &fill(r.path, &missing),
                body.as_ref(),
                &[],
            )
            .await;
        let bad = a
            .send(
                r.method.clone(),
                &fill(r.path, &malformed),
                body.as_ref(),
                &[],
            )
            .await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{} {}: {}",
            r.method,
            r.path,
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{} {}", r.method, r.path);
        assert_eq!(foreign.body, bad.body, "{} {}", r.method, r.path);
        assert_eq!(absent.status, StatusCode::NOT_FOUND);
        assert_eq!(bad.status, StatusCode::NOT_FOUND);
        // The owner still reaches their own.
        let own = b
            .send(r.method.clone(), &fill(r.path, b_ids), body.as_ref(), &[])
            .await;
        // B's event is not an invitation and B's message has none: B's own
        // answer, update and removal get past the id check and are refused
        // (see tests/calendar_meeting.rs for the ones that are done).
        let meeting_action = r.method == Method::POST
            && (r.path.ends_with("/answer") || r.path.contains("/invitation/"));
        // B's draft changed nowhere else and was not sent: B's own choice
        // (with a draft id that is none) and Save To Sent get
        // past the id checks and are refused (see tests/drafts.rs for the
        // ones that are done).
        // B's event to the calendar it is in: past the id checks, refused
        // (see tests/calendar_write.rs for the moves and copies done).
        // B's snooze with a time already passed: likewise (tests/later.rs).
        if r.path.ends_with("/draft/choose")
            || r.path.ends_with("/draft/save-to-sent")
            || r.path.ends_with("/transfer")
            || r.path.ends_with("/snooze")
        {
            assert_eq!(
                own.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{} {}: {}",
                r.method,
                r.path,
                own.body
            );
            checked += 1;
            continue;
        }
        // B's split of B's event gets past the id check and finds the event
        // changed since its editor was read (B's own change above).
        if r.path.ends_with("/split") {
            assert_eq!(own.json()["outcome"], "changed", "{}", own.body);
        }
        // B's open split, left as it is: an answer, not a saved event.
        if r.path == "/mail/calendars/transfers/{transferId}" || r.path.ends_with("/split") {
            assert_eq!(
                own.status,
                StatusCode::OK,
                "{} {}: {}",
                r.method,
                r.path,
                own.body
            );
            checked += 1;
            continue;
        }
        // Subscriptions and imports (tests/calendar_subscribe.rs covers them
        // in full): the subscription routes name B's real subscription, so
        // A's 404 above is about whose it is. B's own refresh, rename and
        // removal are done (in the route list's order), then B's Put Back;
        // B's own file read without a body is refused for its type; the rest
        // of B's own get past the id checks.
        let subscription_status = match r.path {
            "/mail/calendars/{calendarId}/subscription" if r.method == Method::DELETE => {
                Some(StatusCode::NO_CONTENT)
            }
            "/mail/calendars/{calendarId}/import" => Some(StatusCode::UNSUPPORTED_MEDIA_TYPE),
            "/mail/calendars/{calendarId}/subscription"
            | "/mail/calendars/{calendarId}/subscription/refresh"
            | "/mail/calendars/{calendarId}/subscription/restore"
            | "/mail/accounts/{accountId}/calendars/subscriptions"
            | "/mail/calendars/imports/{token}/preview"
            | "/mail/calendars/imports/{token}/events" => Some(StatusCode::OK),
            "/mail/calendars/imports/{token}" => Some(StatusCode::NO_CONTENT),
            _ => None,
        };
        if let Some(status) = subscription_status {
            assert_eq!(own.status, status, "{} {}: {}", r.method, r.path, own.body);
            if r.path == "/mail/accounts/{accountId}/calendars/subscriptions" {
                assert_eq!(own.json()["outcome"], "refused", "{}", own.body);
                assert_eq!(own.json()["problem"], "not_https", "{}", own.body);
            }
            if r.path.ends_with("/events") {
                assert_eq!(
                    own.json()["results"],
                    json!([{ "uid": "not-in-the-file", "result": "unreadable" }])
                );
            }
            checked += 1;
            continue;
        }
        // B's message has no pictures sent inside (only `a.pdf`) and no
        // verified sender, and B trusts nobody: B's own requests get past the
        // id check and find no picture, or are refused (tests/pictures.rs
        // covers the ones that work).
        let picture_status = match r.path {
            "/mail/messages/{messageId}/pictures/{index}"
            | "/mail/messages/{messageId}/picture-archive"
            | "/mail/trusted-senders/{senderId}" => Some(StatusCode::NOT_FOUND),
            "/mail/messages/{messageId}/trusted-sender" => Some(StatusCode::CONFLICT),
            _ => None,
        };
        if let Some(status) = picture_status {
            assert_eq!(own.status, status, "{} {}: {}", r.method, r.path, own.body);
            checked += 1;
            continue;
        }
        // B's own calendar exported: a file, nothing changed
        // (tests/calendar_export.rs covers it in full).
        if r.path == "/mail/calendars/{calendarId}/export" {
            assert_eq!(own.status, StatusCode::OK, "{}", own.body);
            assert!(
                own.json()["fileName"]
                    .as_str()
                    .and_then(|n| n.rsplit_once('.'))
                    .is_some_and(|(_, ext)| ext == "ics"),
                "{}",
                own.body
            );
            checked += 1;
            continue;
        }
        if meeting_action {
            assert_eq!(
                own.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{} {}: {}",
                r.method,
                r.path,
                own.body
            );
            assert_eq!(own.json()["code"], "mail_action_refused", "{}", own.body);
            checked += 1;
            continue;
        }
        assert!(
            own.status.is_success(),
            "{} {}: {}",
            r.method,
            r.path,
            own.body
        );
        // A contacts change of B's is saved: A's refused requests wrote
        // nothing (B's change went over the revision B read before them).
        let contacts_change =
            r.path.starts_with("/mail/address-books/") || r.path.starts_with("/mail/contacts/");
        // B's busy times are answered (nothing is changed).
        if r.path.ends_with("/free-busy") {
            assert_eq!(own.json()["outcome"], "answered", "{}", own.body);
            checked += 1;
            continue;
        }
        let calendar_change = r.path.starts_with("/mail/calendars/") && !r.path.ends_with("/shown");
        if (contacts_change || calendar_change) && r.method != Method::GET {
            let expected = if r.path.ends_with("/delete") {
                "changed"
            } else {
                "saved"
            };
            assert_eq!(
                own.json()["outcome"],
                expected,
                "{} {}: {}",
                r.method,
                r.path,
                own.body
            );
        }
        checked += 1;
    }
    let without_ids = mail_routes.iter().filter(|r| !r.path.contains('{')).count();
    assert_eq!(
        without_ids, 48,
        "GET /mail/accounts, GET /mail/limits, POST /mail/search, POST \
         /mail/search/server, POST /mail/search/server/open and GET and POST \
         /mail/saved-searches (ids in the body: see \
         other_peoples_ids_are_not_found_by_search and \
         other_peoples_saved_searches_are_not_found in tests/mail_security.rs), GET and POST \
         /mail/tags, adopting a found keyword and the five common tags (each \
         person's own list; ids in the body: see \
         other_peoples_tags_are_not_found in tests/mail_security.rs), GET \
         /mail/trusted-senders (each person's own; see tests/pictures.rs), GET and PUT \
         /mail/sync-settings, GET /mail/sync-status (each person's own; see \
         tests/background_sync.rs), GET /mail/address-books and the contacts \
         query, completion, sender check, forgetting and contacts as recipients \
         (see tests/contacts.rs and other_peoples_contact_ids_in_a_body_are_not_found), \
         deleting, Recently Deleted, restoring and exporting contacts (ids in \
         the body: see other_peoples_contact_ids_in_a_body_are_not_found below), \
         GET /mail/calendars and the events of a range (see tests/calendar.rs), \
         calendar Recently Deleted and restoring, GET and PUT \
         /mail/calendar-settings, the reminders and a reminder's state (ids in \
         the body: see tests/calendar_write.rs), GET /mail/calendars/transfers \
         (each person's own: checked above, B's open split is not in A's list), \
         POST /mail/calendars/search (each person's own: see tests/calendar.rs, \
         events_are_searched_in_the_shown_calendars_only_for_their_owner), Not \
         The Same Person, the merge preview and merging (ids in the body: see \
         tests/contacts_merge.rs, another_persons_contacts_and_merges_are_not_found), \
         GET /mail/calendars/subscriptions/removed (each person's own: see \
         tests/calendar_subscribe.rs), GET and POST /mail/signatures, GET and \
         POST /mail/templates, PUT /mail/signature-defaults and PUT \
         /mail/signature-settings (each person's own; ids in the body: see \
         tests/signatures.rs, other_peoples_signatures_and_templates_are_not_found), \
         GET /mail/scheduled, Resume All and GET /mail/snoozed (each person's \
         own: see tests/later.rs)"
    );
    assert_eq!(
        checked,
        mail_routes.len() - without_ids,
        "every route with an id was checked"
    );

    // Review L5: A's own message with B's calendar in the body is not found
    // either, exactly as a calendar that does not exist.
    let add = fill("/mail/messages/{messageId}/invitation/add", &a_ids);
    let foreign = a
        .post(&add, &json!({ "calendarId": b_ids["calendarId"] }))
        .await;
    let absent = a.post(&add, &json!({ "calendarId": "987654321" })).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);

    // The list without ids shows only one's own.
    let list = a.get("/api/v1/mail/accounts").await.json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["email"], ADA);
}

/// A request body with the given id in it.
type BodyWith<'a> = Box<dyn Fn(&str) -> serde_json::Value + 'a>;

/// The contacts routes that take ids in the body (deleting, restoring and
/// exporting contacts, contacts and lists as recipients, and the address
/// book of a copy or of an export), so
/// the sweep above cannot fill them in: A naming B's ids gets exactly the
/// answer of ids that do not exist or are malformed, also when they come
/// with A's own; nothing of B's changes; both reach their own.
/// (`tests/contacts_write.rs` covers a body never being read for someone
/// else's id in the path.)
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn other_peoples_contact_ids_in_a_body_are_not_found() {
    let contacts = FakeContacts::start(BEA, BEA_PASSWORD).await;
    let book_path = contacts.add_book("personal", "Personal");
    let cy = b"BEGIN:VCARD\r\nVERSION:3.0\r\nUID:cy-1\r\nFN:Cy Park\r\nEMAIL:cy@example.net\r\nEND:VCARD\r\n";
    contacts.put_card(&book_path, "cy.vcf", cy);
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let b_account = ids_of(&mut b).await["accountId"].clone();
    let b_contact = contact_of(&mut b, &b_account).await;
    let b_book = book_of(&mut b).await;
    // A copy of B's under Recently Deleted: a new contact, deleted.
    let r = b
        .post(
            &format!("/api/v1/mail/address-books/{b_book}/contacts"),
            &json!({ "fields": { "given": "Di", "family": "Moss" } }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let di = r.json()["contact"]["summary"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = b
        .post("/api/v1/mail/contacts/delete", &json!({ "ids": [di] }))
        .await;
    assert_eq!(r.json()["results"][0]["outcome"], "deleted", "{}", r.body);
    let b_copy = r.json()["results"][0]["deletedId"]
        .as_str()
        .unwrap()
        .to_owned();
    // A gets address books of her own: the same service, now signing her in.
    contacts.set_user(ADA, ADA_PASSWORD);
    let a_account = ids_of(&mut a).await["accountId"].clone();
    let a_contact = contact_of(&mut a, &a_account).await;
    let a_book = book_of(&mut a).await;
    assert_ne!(a_contact, b_contact);
    assert_ne!(a_book, b_book);
    let writes = contacts.writes().len();

    let (delete, restore, export, recipients) = (
        "/api/v1/mail/contacts/delete",
        "/api/v1/mail/contacts/deleted/restore",
        "/api/v1/mail/contacts/export",
        "/api/v1/mail/contacts/recipients",
    );
    let copy = format!("/api/v1/mail/contacts/{a_contact}/copy");
    let missing = "987654321";
    // Each: the path, then the body with B's id, a missing one or a
    // malformed one in its place (after one of A's own, in the mixed ones).
    let cases: Vec<(&str, BodyWith<'_>)> = vec![
        (delete, Box::new(|id| json!({ "ids": [id] }))),
        (delete, Box::new(|id| json!({ "ids": [a_contact, id] }))),
        (restore, Box::new(|id| json!({ "ids": [id] }))),
        (export, Box::new(|id| json!({ "ids": [id] }))),
        (export, Box::new(|id| json!({ "ids": [a_contact, id] }))),
        (export, Box::new(|id| json!({ "bookId": id }))),
        (copy.as_str(), Box::new(|id| json!({ "bookId": id }))),
        (recipients, Box::new(|id| json!({ "ids": [id] }))),
        (recipients, Box::new(|id| json!({ "ids": [a_contact, id] }))),
    ];
    let foreign_of = |path: &str, body: &serde_json::Value| {
        if path == restore {
            b_copy.clone()
        } else if body.get("bookId").is_some() {
            b_book.clone()
        } else {
            b_contact.clone()
        }
    };
    for (path, body) in &cases {
        let foreign_id = foreign_of(path, &body("x"));
        let foreign = a.post(path, &body(&foreign_id)).await;
        let absent = a.post(path, &body(missing)).await;
        let bad = a.post(path, &body("abc")).await;
        let shown = body(&foreign_id);
        assert_eq!(
            (foreign.status, foreign.code().as_str()),
            (StatusCode::NOT_FOUND, "not_found"),
            "{path} {shown}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path} {shown}");
        assert_eq!(foreign.body, bad.body, "{path} {shown}");
    }

    // Nothing of B's (or of A's, named with B's) was written or deleted;
    // A has no copies under Recently Deleted, B's is still there.
    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&book_path).len(), 1);
    assert_eq!(contacts.items(&book_path)["cy.vcf"], cy.to_vec());
    assert_eq!(
        a.get("/api/v1/mail/contacts/deleted").await.json()["items"],
        json!([])
    );
    let r = b.get(&format!("/api/v1/mail/contacts/{b_contact}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let deleted = b.get("/api/v1/mail/contacts/deleted").await.json();
    assert_eq!(deleted["items"][0]["id"], b_copy.as_str(), "{deleted}");

    // A reaches her own (the service signs her in).
    for body in [json!({ "ids": [a_contact] }), json!({ "bookId": a_book })] {
        let r = a.post(export, &body).await;
        assert_eq!(r.status, StatusCode::OK, "{body}: {}", r.body);
        assert_eq!(r.json()["count"], 1, "{body}: {}", r.body);
    }
    let r = a.post(recipients, &json!({ "ids": [a_contact] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["recipients"].as_array().map(Vec::len),
        Some(1),
        "{}",
        r.body
    );
    let r = a.post(&copy, &json!({ "bookId": a_book })).await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);

    // B reaches her own (the service signs her in again).
    contacts.set_user(BEA, BEA_PASSWORD);
    for body in [json!({ "ids": [b_contact] }), json!({ "bookId": b_book })] {
        let r = b.post(export, &body).await;
        assert_eq!(r.status, StatusCode::OK, "{body}: {}", r.body);
    }
    let r = b
        .post(
            &format!("/api/v1/mail/contacts/{b_contact}/copy"),
            &json!({ "bookId": b_book }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let r = b.post(recipients, &json!({ "ids": [b_contact] })).await;
    assert_eq!(
        r.json()["recipients"],
        json!([{ "name": "Cy Park", "address": "cy@example.net" }]),
        "{}",
        r.body
    );
    let r = b.post(restore, &json!({ "ids": [b_copy] })).await;
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);
    let r = b.post(delete, &json!({ "ids": [b_contact] })).await;
    assert_eq!(r.json()["results"][0]["outcome"], "deleted", "{}", r.body);
}

/// Search takes ids in its body (so the sweep above cannot fill them in): B's
/// account or folder is "not found" for A, with the body of an id that does not
/// exist or is malformed; B reaches their own; each finds only their own mail.
#[tokio::test]
async fn other_peoples_ids_are_not_found_by_search() {
    let (_fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let a_ids = ids_of(&mut a).await;
    let b_ids = ids_of(&mut b).await;
    let missing: HashMap<&'static str, String> =
        a_ids.keys().map(|k| (*k, "987654321".to_owned())).collect();
    let malformed: HashMap<&'static str, String> =
        a_ids.keys().map(|k| (*k, "abc".to_owned())).collect();
    for param in ["accountId", "folderId"] {
        let at =
            |ids: &HashMap<&'static str, String>| json!({ "q": "Quarterly", param: ids[param] });
        let foreign = a.post(SEARCH, &at(&b_ids)).await;
        let absent = a.post(SEARCH, &at(&missing)).await;
        let bad = a.post(SEARCH, &at(&malformed)).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body, "{param}");
        assert_eq!(foreign.body, bad.body, "{param}");
        let own = b.post(SEARCH, &at(&b_ids)).await;
        assert_eq!(own.status, StatusCode::OK, "{}", own.body);
        assert_eq!(own.json()["total"], 1, "{}", own.body);
    }
    // The folder filter (with words and without), and Search On The Mail
    // Server: the same answer for B's ids as for missing or malformed ones.
    let cases: [(&str, IdsBody); 5] = [
        (SEARCH, |ids| json!({ "folderIds": [ids["folderId"]] })),
        (
            SEARCH,
            |ids| json!({ "q": "Quarterly", "folderIds": [ids["folderId"]] }),
        ),
        (
            SERVER_SEARCH,
            |ids| json!({ "accountId": ids["accountId"], "q": "Quarterly" }),
        ),
        (
            SERVER_SEARCH,
            |ids| json!({ "accountId": ids["accountId"], "folderId": ids["folderId"], "q": "Quarterly" }),
        ),
        // A's own account with B's folder.
        (
            SERVER_SEARCH,
            |ids| json!({ "accountId": "A", "folderId": ids["folderId"], "q": "x" }),
        ),
    ];
    for (path, body) in cases {
        let fix = |mut v: serde_json::Value| {
            if v["accountId"] == "A" {
                v["accountId"] = json!(a_ids["accountId"]);
            }
            v
        };
        let foreign = a.post(path, &fix(body(&b_ids))).await;
        let absent = a.post(path, &fix(body(&missing))).await;
        let bad = a.post(path, &fix(body(&malformed))).await;
        let shown = body(&b_ids);
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{path} {shown}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path} {shown}");
        assert_eq!(foreign.body, bad.body, "{path} {shown}");
        if shown["accountId"] != "A" {
            let own = b.post(path, &body(&b_ids)).await;
            assert_eq!(own.status, StatusCode::OK, "{path} {shown}: {}", own.body);
        }
    }
    // Opening a mail-server hit: B's folder is not found for A, whatever the
    // UID; B opens their own hit (already stored here, so no fetch).
    let hit = b
        .post(
            SERVER_SEARCH,
            &json!({ "accountId": b_ids["accountId"], "q": "Quarterly" }),
        )
        .await
        .json()["hits"][0]
        .clone();
    let open = |ids: &HashMap<&'static str, String>| json!({ "folderId": ids["folderId"], "uidvalidity": hit["uidvalidity"], "uid": hit["uid"] });
    let foreign = a.post(SERVER_OPEN, &open(&b_ids)).await;
    let absent = a.post(SERVER_OPEN, &open(&missing)).await;
    let bad = a.post(SERVER_OPEN, &open(&malformed)).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, bad.body);
    let own = b.post(SERVER_OPEN, &open(&b_ids)).await;
    assert_eq!(own.status, StatusCode::OK, "{hit}: {}", own.body);
    assert_eq!(own.json()["messageId"], hit["messageId"], "{}", own.body);
    assert_eq!(
        own.json()["conversationId"],
        b_ids["conversationId"].as_str()
    );

    // Both mailboxes hold the same message: each finds only their own copy.
    for (c, ids) in [(&mut a, &a_ids), (&mut b, &b_ids)] {
        let found = c.post(SEARCH, &json!({ "q": "quarterly numb" })).await;
        assert_eq!(found.status, StatusCode::OK, "{}", found.body);
        let found = found.json();
        assert_eq!(found["total"], 1, "{found}");
        let item = &found["items"][0];
        assert_eq!(item["id"], ids["conversationId"].as_str());
        assert_eq!(item["accountId"], ids["accountId"].as_str());
        assert_eq!(item["folderId"], ids["folderId"].as_str());
        assert_eq!(item["subject"], "Quarterly Numbers");
    }
}

/// Search: validation, the result shape, `no-store`, and the per-person rate
/// limit and concurrency limit.
#[tokio::test]
async fn search_is_validated_private_and_limited() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;

    let r = c.post(SEARCH, &json!({ "q": "Hello" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let cache = r.headers.get("cache-control").unwrap().to_str().unwrap();
    assert!(cache.contains("no-store"), "{cache}");
    let page = r.json();
    assert_eq!(page["total"], 1);
    assert_eq!(
        (page["offset"].clone(), page["limit"].clone()),
        (json!(0), json!(50))
    );
    assert_eq!(page["items"][0]["messageCount"], 1);
    assert_eq!(page["items"][0]["hasAttachments"], true);
    assert_eq!(page["items"][0]["answered"], false);
    assert_eq!(page["items"][0]["forwarded"], false);
    assert!(page["items"][0]["participants"].is_array());

    // Query syntax is plain text; punctuation alone finds nothing.
    for q in ["Hello OR x", "\"Hello\" NOT", "NEAR(Hello", "---", "Ⓐ"] {
        let r = c.post(SEARCH, &json!({ "q": q })).await;
        assert_eq!(r.status, StatusCode::OK, "{q}: {}", r.body);
        assert_eq!(r.json()["total"], 0, "{q}");
    }
    // Searching inside a folder; paging.
    let r = c
        .post(
            SEARCH,
            &json!({ "q": "hello", "folderId": ids["folderId"], "limit": 1, "offset": 1 }),
        )
        .await
        .json();
    assert_eq!(
        (r["total"].clone(), r["items"].clone()),
        (json!(1), json!([]))
    );

    // Validation.
    for (query, field, code) in [
        (json!({}), "q", "required"),
        (json!({ "q": "" }), "q", "required"),
        (json!({ "q": "  " }), "q", "required"),
        (json!({ "q": "a", "limit": 0 }), "limit", "invalid"),
        (json!({ "q": "a", "limit": 101 }), "limit", "invalid"),
    ] {
        let r = c.post(SEARCH, &query).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}: {}",
            r.body
        );
        let body = r.json();
        assert_eq!(body["fields"][0]["field"], field, "{query}: {body}");
        assert_eq!(body["fields"][0]["code"], code, "{query}: {body}");
    }
    let long = "a".repeat(201);
    let many = ["word"; 11].join(" ");
    for q in [long.as_str(), many.as_str()] {
        let r = c.post(SEARCH, &json!({ "q": q })).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
        assert_eq!(r.json()["fields"][0]["code"], "too_long");
    }
    // Searches finished (refused ones included) free their slots: the per-person
    // concurrency count is back to zero. (The counting itself is unit-tested in
    // `api::mail`, since a search cannot be held open from here.)
    for _ in 0..=wemailit_server::mail::SEARCHES_PER_PERSON {
        assert_eq!(
            c.post(SEARCH, &json!({ "q": "Hello" })).await.status,
            StatusCode::OK
        );
    }
    assert_eq!(s.state.searches_running(), 0, "the server-wide count too");

    // The words never travel in the URL: the old `GET` is gone, and the body
    // is JSON with known fields only.
    let r = c.get("/api/v1/mail/search?q=Hello").await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{}", r.body);
    let r = c
        .send(
            Method::POST,
            SEARCH,
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);
    let r = c.post(SEARCH, &json!({ "q": "Hello", "query": "x" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::BAD_REQUEST, "invalid_body")
    );
    assert!(!r.body.contains("Hello"), "the words are never echoed");
    // Like every POST: the CSRF token is required.
    let token = c.csrf.take();
    let r = c.post(SEARCH, &json!({ "q": "Hello" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "csrf_rejected"),
        "{}",
        r.body
    );
    c.csrf = token;
}

/// Searches are rate limited per person.
#[tokio::test]
async fn searches_are_rate_limited_per_person() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_search.max = 3;
    let (_fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    for _ in 0..3 {
        assert_eq!(
            a.post(SEARCH, &json!({ "q": "x" })).await.status,
            StatusCode::OK
        );
    }
    let r = a.post(SEARCH, &json!({ "q": "x" })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    // Another person has their own budget.
    assert_eq!(
        b.post(SEARCH, &json!({ "q": "x" })).await.status,
        StatusCode::OK
    );
}

/// The filters of design/mockups/search.html: run in the index, a filter
/// alone is a search, the answer says how fresh each account's copy is, and
/// every bound is a field problem.
#[tokio::test]
async fn search_filters_are_applied_and_bounded() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;

    let r = c.post(SEARCH, &json!({ "hasAttachment": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let page = r.json();
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["items"][0]["matchedMessages"], 1);
    assert_eq!(page["items"][0]["folderCount"], 1);
    let account = &page["accounts"][0];
    assert_eq!(account["accountId"], ids["accountId"].as_str(), "{page}");
    assert!(account["folders"].as_u64().unwrap() >= 1, "{page}");
    assert!(account["lastSynced"].is_i64(), "{page}");
    // A pressed sync records no outcome of its own; a sync by itself does.
    assert!(
        account["syncState"].is_null() || account["syncState"] == "connected",
        "{page}"
    );
    assert_eq!(account["unsyncedFolders"], 0, "{page}");

    for (query, total) in [
        (json!({ "q": "quarterly", "unread": true }), 1),
        (json!({ "q": "quarterly", "flagged": true }), 0),
        (
            json!({ "folderIds": [ids["folderId"]], "sort": "oldest" }),
            1,
        ),
        (json!({ "subject": "numbers" }), 1),
        (json!({ "subject": "holiday" }), 0),
        (json!({ "from": "nobody-at-all" }), 0),
        (json!({ "keywords": ["$label1"] }), 0),
        (json!({ "after": 4_102_444_800_i64 }), 0),
        (json!({ "q": "quarterly", "includeJunkAndTrash": true }), 1),
        // An attachment's name is searched (D29), never its contents.
        (json!({ "q": "a.pdf" }), 1),
    ] {
        let r = c.post(SEARCH, &query).await;
        assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.body);
        assert_eq!(r.json()["total"], total, "{query}: {}", r.body);
    }

    let many: Vec<String> = (1..=51).map(|n| n.to_string()).collect();
    let tags: Vec<String> = (0..101).map(|n| format!("k{n}")).collect();
    for (query, field, code) in [
        (json!({ "q": "a", "offset": 1000 }), "offset", "too_far"),
        (json!({ "folderIds": many }), "folderIds", "too_many"),
        (json!({ "keywords": tags }), "keywords", "too_many"),
        (json!({ "from": "x".repeat(201) }), "from", "too_long"),
        (json!({ "sentTo": "w ".repeat(101) }), "sentTo", "too_long"),
        (json!({ "unread": false }), "q", "required"),
        (
            json!({ "unread": true, "after": 20, "before": 10 }),
            "after",
            "invalid",
        ),
    ] {
        let r = c.post(SEARCH, &query).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}: {}",
            r.body
        );
        let body = r.json();
        assert_eq!(body["fields"][0]["field"], field, "{query}: {body}");
        assert_eq!(body["fields"][0]["code"], code, "{query}: {body}");
    }
    let r = c.post(SEARCH, &json!({ "q": "a", "sort": "random" })).await;
    assert_eq!(r.code(), "invalid_body", "{}", r.body);
}

/// Search On The Mail Server: only when asked, one account, the words as
/// quoted text, validated, rate limited and behind the CSRF check.
#[tokio::test]
async fn search_on_the_mail_server_is_validated_and_limited() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_server_search.max = 6;
    let (_fakes, s) =
        mailfake::start_with(FakeSmtpOptions::default(), |o| o, |b| b.throttle(&policies)).await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;
    let account = ids["accountId"].as_str();

    let r = c
        .post(
            SERVER_SEARCH,
            &json!({ "accountId": account, "q": "quarterly" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let cache = r.headers.get("cache-control").unwrap().to_str().unwrap();
    assert!(cache.contains("no-store"), "{cache}");
    let found = r.json();
    assert_eq!(found["matched"], 1, "{found}");
    assert_eq!(found["hits"][0]["subject"], "Quarterly Numbers");
    assert_eq!(found["hits"][0]["messageId"], ids["messageId"].as_str());
    assert!(found["folders"].as_array().is_some_and(|f| !f.is_empty()));
    // Quotes and command words stay text.
    let r = c
        .post(
            SERVER_SEARCH,
            &json!({ "accountId": account, "q": "x\" OR ALL" }),
        )
        .await;
    assert_eq!(r.json()["matched"], 0, "{}", r.body);

    for (query, field, code) in [
        (json!({ "q": "x" }), "accountId", "required"),
        (json!({ "accountId": account }), "q", "required"),
        (
            json!({ "accountId": account, "q": "x", "since": "01/02/2026" }),
            "since",
            "invalid",
        ),
        (
            json!({ "accountId": account, "q": "x", "limit": 0 }),
            "limit",
            "invalid",
        ),
    ] {
        let r = c.post(SERVER_SEARCH, &query).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}: {}",
            r.body
        );
        let body = r.json();
        assert_eq!(body["fields"][0]["field"], field, "{query}: {body}");
        assert_eq!(body["fields"][0]["code"], code, "{query}: {body}");
    }
    // Counted before anything is read: the seventh is refused.
    let r = c
        .post(SERVER_SEARCH, &json!({ "accountId": account, "q": "x" }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    let token = c.csrf.take();
    let r = c
        .post(SERVER_SEARCH, &json!({ "accountId": account, "q": "x" }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "csrf_rejected")
    );
    c.csrf = token;
}

/// Saved searches: kept per person, at most 20, removal undone, nothing
/// ever deleted.
#[tokio::test]
async fn saved_searches_are_listed_changed_and_removed_with_undo() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;
    let r = c
        .post(
            SAVED,
            &json!({ "name": "Numbers", "query": { "text": "numbers", "scope": "folder",
                "accountId": ids["accountId"], "folderId": ids["folderId"],
                "unread": true, "datePreset": "last30Days", "tags": ["$label1"] } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let made = r.json();
    let id = made["id"].as_str().unwrap().to_owned();
    assert_eq!(made["query"]["folderId"], ids["folderId"].as_str());
    assert_eq!(made["query"]["datePreset"], "last30Days");
    assert!(made["removedAt"].is_null());

    let r = c
        .put(&format!("{SAVED}/{id}"), &json!({ "name": "Bills" }))
        .await;
    assert_eq!(r.json()["name"], "Bills", "{}", r.body);
    assert_eq!(r.json()["query"]["text"], "numbers");

    let r = c.post(&format!("{SAVED}/{id}/remove"), &json!({})).await;
    assert!(r.json()["removedAt"].is_i64(), "{}", r.body);
    let list = c.get(SAVED).await.json();
    assert_eq!(list["items"], json!([]), "{list}");
    assert_eq!(list["removed"][0]["id"], id.as_str());
    assert_eq!(list["max"], 20);
    // A removed one cannot be changed or removed again; it can be put back.
    let r = c
        .put(&format!("{SAVED}/{id}"), &json!({ "name": "X" }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c.post(&format!("{SAVED}/{id}/restore"), &json!({})).await;
    assert!(r.json()["removedAt"].is_null(), "{}", r.body);

    for (body, field, code) in [
        (json!({ "name": " ", "query": {} }), "name", "invalid"),
        (
            json!({ "name": "x".repeat(61), "query": {} }),
            "name",
            "invalid",
        ),
        (
            json!({ "name": "A", "query": { "datePreset": "forever" } }),
            "query",
            "invalid",
        ),
        (
            json!({ "name": "A", "query": { "after": "2026-13-01" } }),
            "query",
            "invalid",
        ),
        (
            json!({ "name": "A", "query": { "text": "x".repeat(201) } }),
            "query",
            "invalid",
        ),
    ] {
        let r = c.post(SAVED, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert_eq!(r.json()["fields"][0]["field"], field, "{body}: {}", r.body);
        assert_eq!(r.json()["fields"][0]["code"], code, "{body}: {}", r.body);
    }
    let r = c
        .post(SAVED, &json!({ "name": "A", "query": { "sql": "1=1" } }))
        .await;
    assert_eq!(r.code(), "invalid_body", "{}", r.body);

    for n in 1..20 {
        let r = c
            .post(
                SAVED,
                &json!({ "name": format!("S{n}"), "query": { "text": "x" } }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = c
        .post(
            SAVED,
            &json!({ "name": "One More", "query": { "text": "x" } }),
        )
        .await;
    assert_eq!(r.json()["fields"][0]["code"], "too_many", "{}", r.body);
    let token = c.csrf.take();
    let r = c.post(&format!("{SAVED}/{id}/remove"), &json!({})).await;
    assert_eq!(r.code(), "csrf_rejected");
    c.csrf = token;
}

/// The Read-Only Folder state (tags.html): in a folder the mail server opens
/// read-only, a tag change answers its own `folder_read_only`, while the
/// other changes keep `mail_action_refused`; either refusal makes the folder
/// known read-only to `tag-rules`, and nothing changes on the mail server.
#[tokio::test]
async fn a_read_only_folder_refuses_tags_with_their_own_code() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut a).await;
    let r = a
        .post("/api/v1/mail/tags", &json!({ "name": "Legal" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let tag = r.json()["tagId"].as_str().unwrap().to_owned();
    let uid = fake.uids("INBOX")[0];
    let before = fake.flags("INBOX", uid);
    fake.set_mailbox_read_only("INBOX", true);
    let folder = &ids["folderId"];
    let rules = format!("/api/v1/mail/folders/{folder}/tag-rules");
    assert_eq!(a.get(&rules).await.json()["readOnly"], false);

    // Flag first: refused as before, and the folder is known read-only now.
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{folder}/flags"),
            &json!({ "messageIds": [ids["messageId"]], "flagged": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    let known = a.get(&rules).await.json();
    assert_eq!(known["known"], true, "{known}");
    assert_eq!(known["readOnly"], true, "{known}");

    // A tag: its own code and the approved wording.
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{folder}/tags"),
            &json!({ "messageIds": [ids["messageId"]], "tagId": tag, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "folder_read_only", "{}", r.body);
    assert_eq!(fake.flags("INBOX", uid), before, "nothing changed");
}

/// An administrator (a local account) has no mail of their own here and cannot
/// read anyone else's; Mailbox Login refuses administrators.
#[tokio::test]
async fn administrators_cannot_read_other_peoples_mail() {
    let (fake, s) = mailfake::start().await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let mut b_ids = ids_of(&mut b).await;
    // No contacts or calendar service here: the first ids they would get.
    b_ids.insert("contactId", "1".to_owned());
    b_ids.insert("bookId", "1".to_owned());
    b_ids.insert("calendarId", "1".to_owned());
    b_ids.insert("eventId", "1".to_owned());
    b_ids.insert("senderId", "1".to_owned());
    // Lists, their undo and calendar transfers (merged from claude/next-wave).
    b_ids.insert("listId", "1".to_owned());
    b_ids.insert("changeId", "1".to_owned());
    b_ids.insert("transferId", "1".to_owned());
    b_ids.insert("mergeId", "1".to_owned());
    // A calendar file read for an import: a token no one has.
    b_ids.insert("token", "0123456789abcdef0123456789abcdef".to_owned());
    // A tag of B's.
    let r = b
        .post("/api/v1/mail/tags", &json!({ "name": "Finance" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert("tagId", r.json()["tagId"].as_str().unwrap().to_owned());
    // A saved search of B's.
    let r = b
        .post(
            "/api/v1/mail/saved-searches",
            &json!({ "name": "Unread", "query": { "text": "", "scope": "allAccounts", "unread": true } }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert("savedSearchId", r.json()["id"].as_str().unwrap().to_owned());
    // A signature and a template of B's, with a file.
    let r = b
        .post(
            "/api/v1/mail/signatures",
            &json!({ "name": "Work", "format": "plain", "body": "B" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    b_ids.insert(
        "signatureId",
        r.json()["signature"]["id"].as_str().unwrap().to_owned(),
    );
    let r = b
        .post(
            "/api/v1/mail/templates",
            &json!({ "name": "Plan", "html": "<p>B</p>",
                "files": [{ "filename": "a.pdf", "contentBase64": "JVBERg==" }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let template = r.json()["template"].clone();
    b_ids.insert("templateId", template["id"].as_str().unwrap().to_owned());
    b_ids.insert(
        "fileId",
        template["files"][0]["id"].as_str().unwrap().to_owned(),
    );
    // Send Later and Snooze ids: B has none, so these name nothing of anyone's.
    b_ids.insert("scheduledId", "1".to_owned());
    b_ids.insert("snoozeId", "1".to_owned());
    let soon = unix_now() + 7200;

    let mut admin = s.client();
    assert_eq!(
        admin.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    assert_eq!(admin.get("/api/v1/mail/accounts").await.body, "[]");
    let (_, table) = routes(&s.state);
    for r in table
        .iter()
        .filter(|r| r.access == Access::Mail && r.path.contains('{'))
    {
        // The open-move choice and an import's preview and batch read their
        // body before the id (a valid one here).
        let body = match r.path {
            "/mail/calendars/transfers/{transferId}" => Some(json!({ "choice": "keep_both" })),
            "/mail/calendars/imports/{token}/preview" => Some(json!({ "calendarId": "1" })),
            "/mail/calendars/imports/{token}/events" => {
                Some(json!({ "calendarId": "1", "uids": ["x"] }))
            }
            // Send Later and Snooze read their body first (a valid one here).
            "/mail/accounts/{accountId}/scheduled" => Some(json!({
                "draft": { "to": [{ "address": "x@example.net" }], "subject": "S", "text": "T" },
                "sendAt": soon, "timeZone": "UTC" })),
            "/mail/scheduled/{scheduledId}/time" => Some(json!({ "sendAt": soon })),
            "/mail/snoozed/{snoozeId}/time" => Some(json!({ "wakeAt": soon })),
            "/mail/folders/{folderId}/snooze" => {
                Some(json!({ "messageIds": ["1"], "wakeAt": soon }))
            }
            "/mail/accounts/{accountId}/snoozed-folder" if r.method == Method::PUT => {
                Some(json!({ "create": true }))
            }
            // A saved search's change reads its body before the id.
            "/mail/saved-searches/{savedSearchId}" => Some(json!({ "name": "Bills" })),
            _ => None,
        };
        let res = admin
            .send(r.method.clone(), &fill(r.path, &b_ids), body.as_ref(), &[])
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{} {}", r.method, r.path);
    }

    // The administrator's address is also a mailbox: Mailbox Login is refused
    // anyway, with the uniform answer.
    fake.add_user(ADMIN_EMAIL, "Admin-Mailbox-Password-1");
    let mut c = s.client();
    let r = c
        .login_mailbox(ADMIN_EMAIL, "Admin-Mailbox-Password-1")
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.code(), "invalid_credentials");
}

/// Unknown mailbox, wrong password, unreachable server and disallowed domain give
/// the same status and body; a disallowed domain never reaches the mail server.
#[tokio::test]
async fn mailbox_login_failures_are_uniform() {
    let (fake, s) = mailfake::start().await;
    // A local person with the same address as a mailbox: the answer does not
    // depend on it.
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Password-1");
    let mut c = s.client();

    let unknown = c
        .login_mailbox("nobody@example.com", "Some-Password-1")
        .await;
    let wrong = c.login_mailbox(ADA, "Wrong-Mailbox-Password").await;
    let wrong_local = c.login_mailbox("carl@example.com", USER_PASSWORD).await;
    let before = fake.connections();
    let disallowed = c.login_mailbox("ada@elsewhere.net", ADA_PASSWORD).await;
    let malformed = c.login_mailbox("not an address", ADA_PASSWORD).await;
    assert_eq!(
        fake.connections(),
        before,
        "no contact for a disallowed domain"
    );

    mailfake::point_mail_server(&s, mailfake::closed_port()).await;
    let unreachable = c.login_mailbox(ADA, ADA_PASSWORD).await;

    for r in [
        &unknown,
        &wrong,
        &wrong_local,
        &disallowed,
        &malformed,
        &unreachable,
    ] {
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
        assert_eq!(r.body, unknown.body);
        assert_eq!(r.set_cookies(), Vec::<String>::new());
    }
    // Nobody was created for the failures.
    let n: i64 = s
        .state
        .db()
        .call(|c| Ok(c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(n, 2, "the administrator and Carl only");
}

/// An added person's first single sign-on that waits for its second step creates
/// a provisional person: Mailbox Login never signs in to it, even with the right
/// mailbox password (here a Mailbox Login person without an identity link, so
/// only the flag refuses).
#[tokio::test]
async fn mailbox_login_never_signs_in_to_a_provisional_person() {
    let (_fake, s) = mailfake::start().await;
    let insert = |provisional: bool| {
        format!(
            "INSERT INTO users (public_id, email, name, role, created_at, updated_at, origin, provisional)
             VALUES ('pub-ada', '{ADA}', 'Ada', 'user', 1, 1, 'mailbox_login', {provisional})"
        )
    };
    let sql = insert(true);
    s.state
        .db()
        .call(move |c| Ok(c.batch(&sql)?))
        .await
        .unwrap();
    let r = s.client().login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(r.code(), "invalid_credentials");
    // The same person once the second step is done is no longer provisional:
    // signed in (the control that the flag alone refused).
    s.state
        .db()
        .call(|c| Ok(c.batch("UPDATE users SET provisional = FALSE WHERE public_id = 'pub-ada'")?))
        .await
        .unwrap();
    let r = s.client().login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn mailbox_login_is_refused_when_turned_off() {
    let (fake, s) = mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    let mut si = a.get("/api/v1/admin/settings/sign-in").await.json();
    si["mailboxLogin"]["enabled"] = json!(false);
    let body = json!({
        "localAccounts": si["localAccounts"],
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": false, "providers": [] }
    });
    // Leaving out a stored provider removes it, which needs "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let before = fake.connections();
    let r = s.client().login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "method_disabled")
    );
    assert_eq!(fake.connections(), before);
    let methods = s.client().get("/api/v1/auth/methods").await.json();
    assert_eq!(methods["mailboxLogin"]["available"], false);
}

/// The sign-in throttles apply before the mail server is contacted.
#[tokio::test]
async fn throttles_apply_before_the_mail_server_is_contacted() {
    let fake = wemailit_core::testing::FakeImap::start().await;
    fake.add_user(ADA, ADA_PASSWORD);
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.login_pair.free_failures = 2;
    let s = TestServer::builder()
        .mail(mailfake::options(&fake))
        .throttle(&policies)
        .build();
    s.set_up().await;
    mailfake::point_mail_server(&s, fake.port()).await;

    let mut c = s.client();
    for _ in 0..2 {
        let r = c.login_mailbox(ADA, "Wrong-Mailbox-Password").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // Locked for this (account, address) pair: refused without contacting the
    // mail server, even with the right password.
    let connections = fake.connections();
    let offered = fake.passwords_offered().len();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(fake.connections(), connections);
    assert_eq!(fake.passwords_offered().len(), offered);
    assert!(!fake.passwords_offered().iter().any(|p| p == ADA_PASSWORD));

    // The per-address attempt limit as well.
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.login_ip_attempts.max = 1;
    let fake2 = wemailit_core::testing::FakeImap::start().await;
    fake2.add_user(ADA, ADA_PASSWORD);
    let s2 = TestServer::builder()
        .mail(mailfake::options(&fake2))
        .throttle(&policies)
        .build();
    s2.set_up().await;
    mailfake::point_mail_server(&s2, fake2.port()).await;
    let mut c = s2.client();
    c.ip = std::net::SocketAddr::from(([198, 51, 100, 7], 1));
    assert_eq!(
        c.login_mailbox(BEA, "x-Wrong-1").await.status,
        StatusCode::UNAUTHORIZED
    );
    let connections = fake2.connections();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(fake2.connections(), connections);
}

/// The mailbox password never appears in a response or in either database file.
#[tokio::test]
async fn mailbox_passwords_are_absent_from_responses_and_both_databases() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;
    c.get(&fill("/mail/messages/{messageId}/body", &ids)).await;
    c.login_mailbox(ADA, "Wrong-Mailbox-Password-7").await;
    for (i, response) in c.log.iter().enumerate() {
        for secret in [ADA_PASSWORD, "Wrong-Mailbox-Password-7"] {
            assert!(
                !response.contains(secret),
                "response {i} contains a password"
            );
        }
    }
    // The stored password is there, sealed.
    let rows: i64 = s
        .state
        .db()
        .call(|c| Ok(c.query_row("SELECT COUNT(*) FROM mail_secrets", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(rows, 1);

    // The server's own data (in PostgreSQL) holds no mailbox password in the clear.
    let stored = s.dir.db_bytes();
    assert!(stored.len() > 64, "too little in the server database");
    for secret in [ADA_PASSWORD, "Wrong-Mailbox-Password-7"] {
        assert!(
            !stored.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "the server database contains a mailbox password"
        );
    }

    // Nor does the engine's mail store (its own PostgreSQL schema), which
    // holds the synced mail.
    let mail = s.dir.mail_db_bytes();
    assert!(
        mail.windows(b"Quarterly Numbers".len())
            .any(|w| w == b"Quarterly Numbers"),
        "the mail store holds no synced mail"
    );
    for secret in [ADA_PASSWORD, "Wrong-Mailbox-Password-7"] {
        assert!(
            !mail.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "the mail store contains a mailbox password"
        );
    }
    // And no file of it in the data directory.
    for entry in std::fs::read_dir(s.dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with("mail.db"), "{name} in the data directory");
    }
}

/// When the mail server stops accepting the stored password, it is deleted and
/// the Mailbox Login sessions end; the next Mailbox Login stores the new one.
#[tokio::test]
async fn a_rejected_stored_password_is_deleted_and_mailbox_sessions_end() {
    let (fake, s) = mailfake::start().await;
    // Carl has a WeMailIt password too, and a local session next to the mailbox one.
    s.add_user("carl@example.com", USER_PASSWORD).await;
    fake.add_user("carl@example.com", "Carl-Mailbox-Old-1");
    let mut mailbox = mailbox_user(&s, "carl@example.com", "Carl-Mailbox-Old-1").await;
    let mut local = s.client();
    assert_eq!(
        local.login("carl@example.com", USER_PASSWORD).await.status,
        StatusCode::OK
    );
    let ids = ids_of(&mut local).await;
    let count = |s: &TestServer| {
        let db = s.state.db().clone();
        async move {
            db.call(|c| {
                Ok(c.query_row("SELECT COUNT(*) FROM mail_secrets", [], |r| r.get::<i64>(0))?)
            })
            .await
            .unwrap()
        }
    };
    assert_eq!(count(&s).await, 1);

    // The mailbox password changes on the mail server.
    fake.add_user("carl@example.com", "Carl-Mailbox-New-2");
    let sync = fill("/mail/accounts/{accountId}/sync", &ids);
    let r = mailbox.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthenticated")
    );
    assert_eq!(count(&s).await, 0, "the stored password was deleted");
    assert_eq!(
        mailbox.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED,
        "the Mailbox Login session ended"
    );
    // The local session stays, and is told what happened.
    assert_eq!(
        local.get("/api/v1/auth/session").await.status,
        StatusCode::OK
    );
    let r = local.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "mail_authentication_failed"
        )
    );

    // Signing in with the new mailbox password stores it again; sync works.
    let mut again = s.client();
    assert_eq!(
        again
            .login_mailbox("carl@example.com", "Carl-Mailbox-New-2")
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(count(&s).await, 1);
    let r = again.send(Method::POST, &sync, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "completed");
}

/// A second sync while one runs is refused as such; sync is rate limited.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_is_one_at_a_time_and_rate_limited() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut c).await;
    let mut second = s.client();
    second.cookies = c.cookies.clone();
    second.csrf = c.csrf.clone();

    // A sync stalls on the mail server; a second one is refused meanwhile.
    let (reached, release) = fake.hold("LIST");
    let sync = fill("/mail/accounts/{accountId}/sync", &ids);
    let first = c.send(Method::POST, &sync, None, &[]);
    let other = async {
        reached.notified().await;
        let r = second.send(Method::POST, &sync, None, &[]).await;
        release.notify_one();
        r
    };
    let (first, other) = tokio::join!(first, other);
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(
        (other.status, other.code().as_str()),
        (StatusCode::CONFLICT, "sync_in_progress")
    );

    let mut limited = false;
    for _ in 0..25 {
        let r = c
            .send(
                Method::POST,
                &fill("/mail/folders/{folderId}/sync", &ids),
                None,
                &[],
            )
            .await;
        if r.status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    assert!(limited, "sync requests are rate limited");
    // POST without the CSRF token is refused.
    c.csrf = None;
    let r = c
        .send(
            Method::POST,
            &fill("/mail/folders/{folderId}/sync", &ids),
            None,
            &[],
        )
        .await;
    assert_eq!(r.code(), "csrf_rejected");
}

/// A ciphertext moved to another row (another account, kind or owner) does not
/// open; deleting an account's secrets, the user, or disabling the user removes
/// them.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario: binding, then each deletion path
async fn mail_secrets_are_bound_to_their_row_and_deleted_with_their_owner() {
    use wemailit_core::{AccountId, OwnerId, Secret, SecretKey, SecretKind, SecretStore};
    let s = TestServer::new();
    s.set_up().await;
    s.add_user("eve@example.com", USER_PASSWORD).await;
    s.add_user("fay@example.com", USER_PASSWORD).await;
    let keys = std::sync::Arc::new(
        wemailit_server::crypto::Keyring::load(&|_| None, s.dir.path()).unwrap(),
    );
    let store =
        wemailit_server::mail::MailSecrets::new(s.state.db().clone(), keys, s.clock.clone());
    let eve = OwnerId::new("user:u-eve-example-com").unwrap();
    let fay = OwnerId::new("user:u-fay-example-com").unwrap();
    let key = |o: &OwnerId, a: i64, k: SecretKind| SecretKey::new(o.clone(), AccountId(a), k);
    let run = |f: Box<dyn FnOnce() + Send>| tokio::task::spawn_blocking(f);

    let st = std::sync::Arc::new(store);
    let s1 = st.clone();
    let (e1, e2, f1) = (
        key(&eve, 1, SecretKind::ImapPassword),
        key(&eve, 2, SecretKind::ImapPassword),
        key(&fay, 3, SecretKind::ImapPassword),
    );
    let (e1c, e2c, f1c) = (e1.clone(), e2.clone(), f1.clone());
    run(Box::new(move || {
        s1.set(&e1c, Secret::new("Eve-Mailbox-1".into())).unwrap();
        s1.set(&e2c, Secret::new("Eve-Mailbox-2".into())).unwrap();
        s1.set(&f1c, Secret::new("Fay-Mailbox-3".into())).unwrap();
        assert_eq!(s1.get(&e1c).unwrap().unwrap().expose(), "Eve-Mailbox-1");
        // An unknown owner cannot store anything.
        let ghost = SecretKey::new(
            OwnerId::new("user:ghost").unwrap(),
            AccountId(9),
            SecretKind::ImapPassword,
        );
        assert!(s1.set(&ghost, Secret::new("x".into())).is_err());
    }))
    .await
    .unwrap();

    // Copy Eve's account-1 ciphertext over account 2's row and over Fay's row.
    s.state
        .db()
        .call(|c| {
            c.batch(
                "UPDATE mail_secrets SET nonce = (SELECT nonce FROM mail_secrets WHERE account = 1),
                        ciphertext = (SELECT ciphertext FROM mail_secrets WHERE account = 1)
                  WHERE account IN (2, 3);",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let s2 = st.clone();
    let (e1c, e2c, f1c) = (e1.clone(), e2.clone(), f1.clone());
    run(Box::new(move || {
        assert!(s2.get(&e1c).unwrap().is_some(), "the original still opens");
        assert!(s2.get(&e2c).is_err(), "moved to another account: refused");
        assert!(s2.get(&f1c).is_err(), "moved to another owner: refused");
        // Deleting an account removes all its secrets at once.
        s2.delete_account(
            &OwnerId::new("user:u-eve-example-com").unwrap(),
            AccountId(1),
        )
        .unwrap();
        assert!(s2.get(&e1c).unwrap().is_none());
    }))
    .await
    .unwrap();

    let rows = |db: wemailit_server::store::Db, owner: &'static str| async move {
        db.call(move |c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM mail_secrets WHERE owner = ?1",
                [owner],
                |r| r.get::<i64>(0),
            )?)
        })
        .await
        .unwrap()
    };
    assert_eq!(
        rows(s.state.db().clone(), "user:u-eve-example-com").await,
        1
    );
    // Disabling Eve deletes hers; deleting Fay deletes hers.
    s.state
        .db()
        .call(|c| {
            c.execute(
                "UPDATE users SET disabled = TRUE WHERE email = 'eve@example.com'",
                [],
            )?;
            c.execute("DELETE FROM users WHERE email = 'fay@example.com'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        rows(s.state.db().clone(), "user:u-eve-example-com").await,
        0
    );
    assert_eq!(
        rows(s.state.db().clone(), "user:u-fay-example-com").await,
        0
    );
    // And a disabled person cannot get one stored again.
    let s3 = st.clone();
    run(Box::new(move || {
        assert!(s3.set(&e1, Secret::new("again".into())).is_err());
    }))
    .await
    .unwrap();
}

/// Restarting with the previous key as "previous" re-encrypts mail passwords too.
#[tokio::test]
async fn mail_secrets_join_key_rotation() {
    let (_fake, s) = mailfake::start().await;
    let _c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let TestServer {
        dir, state, app, ..
    } = s;
    drop(app);
    drop(state);
    let old = wemailit_server::crypto::Keyring::load(&|_| None, dir.path()).unwrap();
    let old_id = old.current_id().to_owned();
    let text = std::fs::read_to_string(dir.path().join("secret.key")).unwrap();
    let new_key = wemailit_server::crypto::MasterKey::from_bytes(&[7; 32]).unwrap();
    let rotated = wemailit_server::crypto::Keyring::new(new_key).with_previous(vec![
        wemailit_server::crypto::MasterKey::from_base64(&text).unwrap(),
    ]);
    let state = wemailit_server::AppState::open(dir.options(), rotated).unwrap();
    let ids: Vec<String> = state
        .db()
        .call(|c| {
            let mut st = c.prepare("SELECT key_id FROM mail_secrets")?;
            let v = st
                .query_map([], |r| r.get(0))?
                .collect::<wemailit_sql::Result<Vec<String>>>()?;
            Ok(v)
        })
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], old_id);
}

/// Delete and its Undo leave one copy: after both folders sync, the message
/// is in the Inbox once and Trash is empty.
#[tokio::test]
async fn undo_of_delete_leaves_one_copy_after_a_sync() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut a).await;
    let inbox = &ids["folderId"];
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{inbox}/move"),
            &json!({ "conversationIds": [ids["conversationId"]], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let report = r.json();
    let trash = report["targetFolderId"].as_str().unwrap().to_owned();
    let moved = report["results"][0]["movedToMessageId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = a
        .post(
            &format!("/api/v1/mail/folders/{trash}/move"),
            &json!({ "messageIds": [moved], "targetFolderId": inbox }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["done"], 1, "{}", r.body);
    for folder in [inbox.as_str(), trash.as_str()] {
        let r = a
            .send(
                Method::POST,
                &format!("/api/v1/mail/folders/{folder}/sync"),
                None,
                &[],
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let count = |page: serde_json::Value| page["items"].as_array().map_or(0, Vec::len);
    let in_inbox = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let in_trash = a
        .get(&format!("/api/v1/mail/folders/{trash}/conversations"))
        .await
        .json();
    assert_eq!(count(in_inbox), 1);
    assert_eq!(count(in_trash), 0);
    assert_eq!(fake.uids("Trash").len(), 0);
}

/// A flag change reports each message's read and flag state just before it, as
/// the mail server had it (for Undo), also when another mail program changed
/// it and WeMailIt has not synced since. Moves leave both out.
#[tokio::test]
async fn flag_changes_report_the_servers_earlier_state() {
    let (fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let ids = ids_of(&mut a).await;
    let inbox = &ids["folderId"];
    let flags = format!("/api/v1/mail/folders/{inbox}/flags");
    let r = a
        .post(
            &flags,
            &json!({ "messageIds": [ids["messageId"]], "seen": false, "flagged": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let r = a
        .post(
            &flags,
            &json!({ "messageIds": [ids["messageId"]], "seen": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let result = &r.json()["results"][0];
    assert_eq!(result["outcome"], "done", "{result}");
    assert_eq!(result["wasSeen"], false, "{result}");
    assert_eq!(result["wasFlagged"], false, "{result}");

    // Flagged in another mail program; no sync since.
    for uid in fake.uids("INBOX") {
        fake.set_flags("INBOX", uid, &["\\Seen", "\\Flagged"]);
    }
    let r = a
        .post(
            &flags,
            &json!({ "messageIds": [ids["messageId"]], "flagged": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let result = &r.json()["results"][0];
    // So Undo leaves the other program's flag alone.
    assert_eq!(result["wasFlagged"], true, "{result}");
    assert_eq!(result["wasSeen"], true, "{result}");

    let r = a
        .post(
            &format!("/api/v1/mail/folders/{inbox}/move"),
            &json!({ "conversationIds": [ids["conversationId"]], "target": "trash" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let result = &r.json()["results"][0];
    assert!(result.get("wasSeen").is_none(), "{result}");
    assert!(result.get("wasFlagged").is_none(), "{result}");
}

/// Save All (`GET /mail/messages/{messageId}/attachment-archive`): the owner
/// gets one stored ZIP of the listed attachments, without the message being
/// marked read; a picture shown in the text is not in it (it has its own Save
/// All); a message that lists no attachment has no ZIP (`404`). Another
/// person's message is covered by the route sweep above and `mail_security`.
#[tokio::test]
async fn save_all_answers_one_zip_of_the_listed_attachments() {
    let (fake, s) = mailfake::start().await;
    fake.add_raw_message(
        "INBOX",
        b"From: Sam <sam@example.org>\r\n\
To: ada@example.com\r\n\
Subject: Pack\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <pack@example.org>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/html\r\n\
\r\n\
<p>Hi</p><img src=\"cid:logo\">\r\n\
--b\r\n\
Content-Type: image/png\r\n\
Content-ID: <logo>\r\n\
Content-Disposition: inline; filename=\"logo.png\"\r\n\
\r\n\
png\r\n\
--b\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"plan.pdf\"\r\n\
\r\n\
plan\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\
\r\n\
notes\r\n\
--b--\r\n",
    );
    fake.add_raw_message(
        "INBOX",
        b"From: Sam <sam@example.org>\r\n\
To: ada@example.com\r\n\
Subject: Only Text\r\n\
Date: Mon, 03 Jun 2024 12:00:00 +0000\r\n\
Message-ID: <text@example.org>\r\n\
\r\n\
No files.\r\n",
    );
    let mut ada = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let inbox = ids_of(&mut ada).await["folderId"].clone();
    let page = ada
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let mut by_subject = HashMap::new();
    for item in page["items"].as_array().unwrap() {
        let conv = ada
            .get(&format!(
                "/api/v1/mail/conversations/{}",
                item["id"].as_str().unwrap()
            ))
            .await
            .json();
        for m in conv["messages"].as_array().unwrap() {
            by_subject.insert(
                m["subject"].as_str().unwrap().to_owned(),
                m["id"].as_str().unwrap().to_owned(),
            );
        }
    }
    let path = |id: &str| format!("/api/v1/mail/messages/{id}/attachment-archive");

    let r = ada.get(&path(&by_subject["Pack"])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers.get("content-type").unwrap(), "application/zip");
    let entries: Vec<(String, Vec<u8>)> = common::zip_entries(&r.bytes)
        .into_iter()
        .map(|(n, d, _)| (n, d))
        .collect();
    assert_eq!(
        entries,
        [
            ("plan.pdf".to_owned(), b"plan".to_vec()),
            ("notes.txt".to_owned(), b"notes".to_vec())
        ]
    );
    // Downloading changed nothing on the mail server (BODY.PEEK only).
    assert!(!fake.received("STORE"));

    let r = ada.get(&path(&by_subject["Only Text"])).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::NOT_FOUND, "not_found"),
        "{}",
        r.body
    );
}
