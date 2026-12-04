//! Calendars, round three: meetings. Answering in the calendar
//! (`/api/v1/mail/calendars/events/{eventId}/answer`), deleting with `tell`,
//! and the invitation card of a mail (`/mail/messages/{messageId}/invitation`
//! and its `answer`, `update` and `remove`), against the engine's fake IMAP,
//! SMTP and DAV servers, all on 127.0.0.1. Invitations are hostile input:
//! reading never writes or sends, a sender who is not the organizer can do
//! nothing, and answers go to the organizer only.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, MailFakes, ADA, ADA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeContacts;

const CALENDARS: &str = "/api/v1/mail/calendars";
/// November 2026 (UTC).
const NOVEMBER: &str =
    "/api/v1/mail/calendars/events?from=1793491200&to=1796083200&timeZone=Europe%2FBerlin";

/// A meeting Mira organizes that the calendar server put in Ada's calendar
/// (SOGo: it sends Ada's answer itself).
const REVIEW: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:review\r\nDTSTAMP:20261101T000000Z\r\nSEQUENCE:0\r\nSUMMARY:Review\r\n\
DTSTART:20261124T130000Z\r\nDTEND:20261124T140000Z\r\n\
ORGANIZER;CN=Mira:mailto:mira@example.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:ada@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.com\r\n\
X-KEEP;A=1:kept as is\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// A calendar service with "Work" (writable, the Review meeting).
async fn service() -> (FakeContacts, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let work = f.add_calendar("work", "Work", None);
    f.put_event(&work, "review.ics", REVIEW);
    (f, work)
}

/// A mail from `from` with a `text/calendar` part (`method`, `body`).
fn invitation_mail(id: &str, from: &str, subject: &str, method: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: ada@example.com\r\nSubject: {subject}\r\n\
         Message-ID: <{id}@example.com>\r\nDate: Mon, 23 Nov 2026 09:00:00 +0000\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nYou are invited.\r\n\
         --b\r\nContent-Type: text/calendar; charset=utf-8; method={method}\r\n\r\n{body}\r\n--b--\r\n"
    )
    .into_bytes()
}

/// An invitation to "Launch" (UID `launch`), organized by Mira.
fn launch(method: &str, sequence: u32, extra: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n\
         UID:launch\r\nDTSTAMP:20261120T080000Z\r\nSEQUENCE:{sequence}\r\nSUMMARY:Launch\r\n\
         DTSTART:20261125T150000Z\r\nDTEND:20261125T160000Z\r\n\
         ORGANIZER;CN=Mira:mailto:mira@example.com\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:ada@example.com\r\n{extra}\
         END:VEVENT\r\nEND:VCALENDAR"
    )
}

async fn mailbox_user(s: &TestServer) -> (Client<'_>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    (c, id)
}

/// Syncs the account's mail and calendars; returns the Work calendar's id.
async fn synced(c: &mut Client<'_>, account: &str) -> String {
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let path = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    let r = c.send(Method::POST, &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..200 {
        if c.get(&path).await.json()["state"] == "finished" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let list = c.get(CALENDARS).await.json();
    list["accounts"][0]["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Work")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The id of the Inbox message titled `subject`.
async fn message_of(c: &mut Client<'_>, account: &str, subject: &str) -> String {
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
    let conversation = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["subject"] == subject)
        .unwrap_or_else(|| panic!("{subject} in {page}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    conv["messages"][0]["id"].as_str().unwrap().to_owned()
}

/// The conversation message of the Inbox message titled `subject`.
async fn message_view(c: &mut Client<'_>, account: &str, subject: &str) -> Value {
    let id = message_of(c, account, subject).await;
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
    for item in page["items"].as_array().unwrap() {
        let conv = c
            .get(&format!(
                "/api/v1/mail/conversations/{}",
                item["id"].as_str().unwrap()
            ))
            .await
            .json();
        for m in conv["messages"].as_array().unwrap() {
            if m["id"] == id.as_str() {
                return m.clone();
            }
        }
    }
    panic!("{subject} not found");
}

/// The event id of the first occurrence titled `summary`, if shown.
async fn event_of(c: &mut Client<'_>, summary: &str) -> Option<Value> {
    let range = c.get(NOVEMBER).await.json();
    range["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["summary"] == summary)
        .cloned()
}

async fn audit(s: &TestServer) -> Vec<(String, String)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, details FROM audit_log WHERE action LIKE 'mail.calendar_%' \
                 OR action LIKE 'mail.invitation_%' ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap()
}

async fn start() -> (FakeContacts, String, MailFakes, TestServer) {
    let (f, work) = service().await;
    let (fakes, s) = mailfake::start_with_contacts(&f).await;
    (f, work, fakes, s)
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn an_outside_invitation_is_read_answered_and_added() {
    let (f, work_path, fakes, s) = start().await;
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "inv1",
            "Mira <mira@example.com>",
            "Invitation: Launch",
            "REQUEST",
            &launch("REQUEST", 0, ""),
        ),
    );
    let (mut c, account) = mailbox_user(&s).await;
    let work = synced(&mut c, &account).await;
    let message = message_of(&mut c, &account, "Invitation: Launch").await;
    let writes = f.writes().len();

    // Reading changes, adds and sends nothing.
    let r = c
        .get(&format!("/api/v1/mail/messages/{message}/invitation"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let card = r.json()["invitation"].clone();
    assert_eq!(card["kind"], "new", "{card}");
    assert_eq!(card["method"], "request");
    assert_eq!(card["summary"], "Launch");
    assert_eq!(card["organizer"]["address"], "mira@example.com");
    assert_eq!(card["senderMatches"], true);
    assert_eq!(card["addressedToYou"], true);
    assert_eq!(card["replyBy"], "wemailit");
    assert_eq!(card["actions"]["answer"], true);
    assert_eq!(card["calendars"][0]["id"], work.as_str());
    // No Authentication-Results from Ada's own server: not verified.
    assert_eq!(card["senderVerified"], false);
    assert_eq!(card["outdated"], false);
    assert_eq!(card["timesKnown"], true);
    // The viewer's zone is taken; one that is not a zone names the field.
    let r = c
        .get(&format!(
            "/api/v1/mail/messages/{message}/invitation?timeZone=Europe%2FBerlin"
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .get(&format!(
            "/api/v1/mail/messages/{message}/invitation?timeZone=Mars%2FOlympus"
        ))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.body.contains("timeZone"), "{}", r.body);
    // The conversation says which message holds an invitation.
    let view = message_view(&mut c, &account, "Invitation: Launch").await;
    assert_eq!(view["hasInvitation"], true, "{view}");
    let view = message_view(&mut c, &account, "Quarterly Numbers").await;
    assert_eq!(view["hasInvitation"], false, "{view}");
    assert_eq!(f.writes().len(), writes);
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");

    // A plain mail has no card.
    let plain = message_of(&mut c, &account, "Quarterly Numbers").await;
    let r = c
        .get(&format!("/api/v1/mail/messages/{plain}/invitation"))
        .await;
    assert_eq!(r.json()["invitation"], Value::Null, "{}", r.body);

    // A calendar that is not one of Ada's is not found, before anything.
    let answer = format!("/api/v1/mail/messages/{message}/invitation/answer");
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "calendarId": "987654321" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Accepting without a calendar names the field.
    let r = c.post(&answer, &json!({ "answer": "accepted" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.body.contains("calendarId"), "{}", r.body);
    // Another answer than the three names the field (422, as everywhere).
    let r = c
        .post(
            &answer,
            &json!({ "answer": "delegated", "calendarId": work }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "answer", "{}", r.body);
    assert_eq!(f.writes().len(), writes);
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");

    // Accepted: added to Work and the answer sent to Mira only.
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "calendarId": work, "comment": "See you there" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let done = r.json();
    assert_eq!(done["outcome"], "saved", "{done}");
    assert_eq!(done["sent"], true);
    assert_eq!(done["reply"], "sent");
    assert_eq!(done["added"], true);
    assert!(done["eventId"].is_string());
    assert_eq!(done["invitation"]["kind"], "current", "{done}");
    assert_eq!(done["invitation"]["yourAnswer"], "accepted");
    // Stored under a name the server made (never the invitation's UID).
    let items = f.items(&work_path);
    let (name, added) = items
        .iter()
        .find(|(_, v)| String::from_utf8_lossy(v).contains("UID:launch"))
        .unwrap();
    assert!(!name.contains("launch"), "{name}");
    let added = String::from_utf8_lossy(added);
    assert!(!added.contains("METHOD"), "{added}");
    assert!(
        added.contains("PARTSTAT=ACCEPTED:mailto:ada@example.com"),
        "{added}"
    );
    assert!(added.contains("SCHEDULE-AGENT=CLIENT"), "{added}");
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].recipients, vec!["mira@example.com".to_owned()]);
    let data = String::from_utf8_lossy(&sent[0].data);
    assert!(data.contains("method=REPLY"), "{data}");
    assert!(data.contains("METHOD:REPLY"), "{data}");
    // Shown in the calendar, with Ada's answer.
    let shown = event_of(&mut c, "Launch").await.expect("Launch is shown");
    assert_eq!(shown["myAnswer"], "accepted");

    // Recorded without any text of the event, the mail or the comment.
    let log = audit(&s).await;
    let (action, details) = log.last().unwrap();
    assert_eq!(action, "mail.invitation_answered");
    for secret in ["Launch", "See you", "mira@", "launch"] {
        assert!(!details.contains(secret), "{details}");
    }
}

#[tokio::test]
async fn a_sender_who_is_not_the_organizer_can_do_nothing() {
    let (f, _, fakes, s) = start().await;
    // Eve sends Mira's invitation, then Mira's "cancellation".
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "spoof1",
            "Eve <eve@evil.example>",
            "Invitation: Launch",
            "REQUEST",
            &launch("REQUEST", 0, ""),
        ),
    );
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "spoof2",
            "Eve <eve@evil.example>",
            "Cancelled: Review",
            "CANCEL",
            &String::from_utf8_lossy(REVIEW)
                .replace("VERSION:2.0\r\n", "VERSION:2.0\r\nMETHOD:CANCEL\r\n")
                .replace("SEQUENCE:0", "SEQUENCE:5\r\nSTATUS:CANCELLED"),
        ),
    );
    let (mut c, account) = mailbox_user(&s).await;
    let work = synced(&mut c, &account).await;
    let writes = f.writes().len();

    let message = message_of(&mut c, &account, "Invitation: Launch").await;
    let card = c
        .get(&format!("/api/v1/mail/messages/{message}/invitation"))
        .await
        .json()["invitation"]
        .clone();
    assert_eq!(card["senderMatches"], false, "{card}");
    assert_eq!(card["senderAddress"], "eve@evil.example");
    assert_eq!(
        card["actions"],
        json!({ "answer": false, "update": false, "remove": false, "addOnly": false })
    );
    assert!(card["reason"].is_string());
    let r = c
        .post(
            &format!("/api/v1/mail/messages/{message}/invitation/answer"),
            &json!({ "answer": "accepted", "calendarId": work }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_action_refused");

    let cancel = message_of(&mut c, &account, "Cancelled: Review").await;
    let card = c
        .get(&format!("/api/v1/mail/messages/{cancel}/invitation"))
        .await
        .json()["invitation"]
        .clone();
    assert_eq!(card["kind"], "cancel", "{card}");
    assert_eq!(card["actions"]["remove"], false);
    let revision = card["event"]["revision"].clone();
    let r = c
        .post(
            &format!("/api/v1/mail/messages/{cancel}/invitation/remove"),
            &json!({ "revision": revision }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_action_refused");

    // Nothing was written or sent; the Review is still there.
    assert_eq!(f.writes().len(), writes);
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
    assert!(event_of(&mut c, "Review").await.is_some());
}

#[tokio::test]
async fn an_invitation_in_the_calendar_is_answered_there() {
    let (f, work_path, fakes, s) = start().await;
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    let review = event_of(&mut c, "Review").await.expect("Review is shown");
    assert_eq!(review["myAnswer"], "needs_action");
    let id = review["eventId"].as_str().unwrap().to_owned();
    let details = c.get(&format!("{CALENDARS}/events/{id}")).await.json();
    assert_eq!(details["role"], "attendee", "{details}");
    assert_eq!(details["myAnswer"], "needs_action");
    assert_eq!(details["repliesBy"], "server");
    let revision = details["revision"].clone();
    assert!(revision.is_string());

    // The organizer's event cannot be edited, only answered.
    let editor = c
        .get(&format!("{CALENDARS}/events/{id}/editor"))
        .await
        .json();
    assert_eq!(editor["notEditable"], "meeting");

    // An old revision: changed, nothing written or sent.
    let answer = format!("{CALENDARS}/events/{id}/answer");
    let writes = f.writes().len();
    let r = c
        .post(
            &answer,
            &json!({ "answer": "declined", "revision": "\"old\"" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "changed", "{}", r.body);
    assert_eq!(f.writes().len(), writes);

    // Declined: written there (the server tells Mira), hidden from the views.
    let r = c
        .post(
            &answer,
            &json!({ "answer": "declined", "revision": revision }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(r.json()["sent"], true);
    assert_eq!(r.json()["reply"], "by_server");
    let stored = String::from_utf8(f.items(&work_path)["review.ics"].clone()).unwrap();
    assert!(stored.contains("PARTSTAT=DECLINED"), "{stored}");
    assert!(stored.contains("X-KEEP;A=1:kept as is\r\n"), "{stored}");
    assert!(stored.contains("ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.com"));
    // SOGo sends this answer: WeMailIt sends nothing.
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
    assert!(event_of(&mut c, "Review").await.is_none());
    // Asked for, the declined meeting is there, marked declined.
    let range = c.get(&format!("{NOVEMBER}&showDeclined=true")).await.json();
    let shown = range["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["summary"] == "Review")
        .cloned()
        .expect("declined Review shown when asked");
    assert_eq!(shown["declined"], true, "{shown}");
    let r = c.get(&format!("{NOVEMBER}&showDeclined=maybe")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.body.contains("showDeclined"), "{}", r.body);
    let details = c.get(&format!("{CALENDARS}/events/{id}")).await.json();
    assert_eq!(details["declined"], true, "{details}");
    let log = audit(&s).await;
    assert_eq!(log.last().unwrap().0, "mail.calendar_event_answered");
    assert!(!log.last().unwrap().1.contains("Review"));

    // Not an invitation (Ada's own event): refused.
    let r = c
        .post(
            &format!("{CALENDARS}/events/987654321/answer"),
            &json!({ "answer": "accepted", "revision": "\"x\"" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

#[tokio::test]
async fn deleting_an_invitation_tells_the_organizer_only_when_asked() {
    let (f, work_path, fakes, s) = start().await;
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    let review = event_of(&mut c, "Review").await.unwrap();
    let id = review["eventId"].as_str().unwrap().to_owned();
    let details = c.get(&format!("{CALENDARS}/events/{id}")).await.json();

    // One day of an invitation cannot be deleted on its own.
    let r = c
        .post(
            &format!("{CALENDARS}/events/{id}/delete"),
            &json!({ "revision": details["revision"], "occurrence": 0 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // Deleted, nobody told: a copy is kept; the server is asked not to
    // answer for Ada.
    let r = c
        .post(
            &format!("{CALENDARS}/events/{id}/delete"),
            &json!({ "revision": details["revision"], "series": true, "tell": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "deleted", "{}", r.body);
    assert!(r.json()["deletedId"].is_string());
    assert!(!f.items(&work_path).contains_key("review.ics"));
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
    let deleted = c.get(&format!("{CALENDARS}/deleted")).await.json();
    assert_eq!(deleted["items"].as_array().unwrap().len(), 1, "{deleted}");
}

/// The organizer's cancellation, from a sender Ada's own server did not
/// verify: Remove From Calendar needs `confirmUnverified`.
#[tokio::test]
async fn an_unverified_cancellation_needs_a_confirmation() {
    let (f, work_path, fakes, s) = start().await;
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "cancel1",
            "Mira <mira@example.com>",
            "Cancelled: Review",
            "CANCEL",
            &String::from_utf8_lossy(REVIEW)
                .replace("VERSION:2.0\r\n", "VERSION:2.0\r\nMETHOD:CANCEL\r\n")
                .replace("SEQUENCE:0", "SEQUENCE:5\r\nSTATUS:CANCELLED"),
        ),
    );
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    let cancel = message_of(&mut c, &account, "Cancelled: Review").await;
    let card = c
        .get(&format!("/api/v1/mail/messages/{cancel}/invitation"))
        .await
        .json()["invitation"]
        .clone();
    assert_eq!(card["kind"], "cancel", "{card}");
    assert_eq!(card["senderMatches"], true);
    assert_eq!(card["senderVerified"], false);
    assert_eq!(card["actions"]["remove"], true, "{card}");
    let revision = card["event"]["revision"].clone();
    let remove = format!("/api/v1/mail/messages/{cancel}/invitation/remove");
    let writes = f.writes().len();
    let r = c.post(&remove, &json!({ "revision": revision })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        r.json()["fields"][0]["field"],
        "confirmUnverified",
        "{}",
        r.body
    );
    assert_eq!(f.writes().len(), writes);
    assert!(f.items(&work_path).contains_key("review.ics"));
    let r = c
        .post(
            &remove,
            &json!({ "revision": revision, "confirmUnverified": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "deleted", "{}", r.body);
    assert_eq!(r.json()["reply"], "not_sent");
    assert!(!f.items(&work_path).contains_key("review.ics"));
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
}

/// Meetings D3 and D4: an invitation that reached Ada through a list leads
/// with Add To My Calendar Only; answering as her own address (the only one
/// offered) is a deliberate choice carried as `answerAsSelf`.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn an_invitation_not_for_your_address_is_added_without_answering() {
    let (f, work_path, fakes, s) = start().await;
    let to_list =
        launch("REQUEST", 0, "").replace("mailto:ada@example.com", "mailto:all-staff@example.com");
    // Sent to the list (review CR L: the card names the address it came through).
    let mail = String::from_utf8(invitation_mail(
        "list1",
        "Mira <mira@example.com>",
        "Invitation: Launch",
        "REQUEST",
        &to_list,
    ))
    .unwrap()
    .replace("To: ada@example.com", "To: all-staff@example.com");
    fakes.imap.add_raw_message("INBOX", mail.as_bytes());
    let (mut c, account) = mailbox_user(&s).await;
    let work = synced(&mut c, &account).await;
    let message = message_of(&mut c, &account, "Invitation: Launch").await;
    let card = c
        .get(&format!("/api/v1/mail/messages/{message}/invitation"))
        .await
        .json()["invitation"]
        .clone();
    assert_eq!(card["addressedToYou"], false, "{card}");
    assert_eq!(card["youAnswerAs"], "ada@example.com");
    assert_eq!(card["actions"]["addOnly"], true, "{card}");
    assert_eq!(card["actions"]["answer"], true);
    assert_eq!(card["via"], "all-staff@example.com", "{card}");
    let writes = f.writes().len();

    // Answering without the deliberate choice names the field; no other
    // address can be given.
    let answer = format!("/api/v1/mail/messages/{message}/invitation/answer");
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "calendarId": work }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "answerAsSelf", "{}", r.body);
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "calendarId": work, "answerAsSelf": true,
                "answerAs": "boss@example.com" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // Add To My Calendar Only: a calendar not Ada's is not found; no
    // calendar is a bad body.
    let add = format!("/api/v1/mail/messages/{message}/invitation/add");
    let r = c.post(&add, &json!({ "calendarId": "987654321" })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c.post(&add, &json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(f.writes().len(), writes);

    let r = c.post(&add, &json!({ "calendarId": work })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let done = r.json();
    assert_eq!(done["outcome"], "saved", "{done}");
    assert_eq!(done["reply"], "not_sent");
    assert_eq!(done["sent"], false);
    assert_eq!(done["added"], true);
    // Review L1: the copy has its own UID and names where it came from, so
    // the mail still reads as new; the copy is found as Ada's own.
    assert_eq!(done["invitation"]["kind"], "new", "{done}");
    assert_eq!(done["invitation"]["actions"]["addOnly"], false);
    assert_eq!(done["invitation"]["actions"]["answer"], false);
    let items = f.items(&work_path);
    let (_, added) = items
        .iter()
        .find(|(_, v)| String::from_utf8_lossy(v).contains("X-WEMAILIT-ADDED-FROM:launch"))
        .unwrap();
    let added = String::from_utf8_lossy(added);
    assert!(!added.contains("UID:launch\r\n"), "{added}");
    assert!(added.contains("UID:wemailit-added-"), "{added}");
    for absent in ["ORGANIZER", "ATTENDEE", "METHOD", "all-staff"] {
        assert!(!added.contains(absent), "{added}");
    }
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
    // Asked again: refused, nothing more written.
    let writes = f.writes().len();
    let r = c.post(&add, &json!({ "calendarId": work })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(f.writes().len(), writes);
    let log = audit(&s).await;
    let (action, details) = log.last().unwrap();
    assert_eq!(action, "mail.invitation_added");
    for secret in ["Launch", "mira@", "launch", "all-staff"] {
        assert!(!details.contains(secret), "{details}");
    }
}

/// Meetings D3: Answer As, carried as `answerAsSelf`, answers as Ada's own
/// address, to the organizer only.
#[tokio::test]
async fn answering_an_invitation_not_for_you_is_a_deliberate_choice() {
    let (f, work_path, fakes, s) = start().await;
    let to_list =
        launch("REQUEST", 0, "").replace("mailto:ada@example.com", "mailto:all-staff@example.com");
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "list2",
            "Mira <mira@example.com>",
            "Invitation: Launch",
            "REQUEST",
            &to_list,
        ),
    );
    let (mut c, account) = mailbox_user(&s).await;
    let work = synced(&mut c, &account).await;
    let message = message_of(&mut c, &account, "Invitation: Launch").await;
    let r = c
        .post(
            &format!("/api/v1/mail/messages/{message}/invitation/answer"),
            &json!({ "answer": "accepted", "calendarId": work, "answerAsSelf": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["reply"], "sent", "{}", r.body);
    let sent = fakes.smtp.messages();
    assert_eq!(sent.len(), 1, "one answer only");
    assert_eq!(sent[0].recipients, vec!["mira@example.com".to_owned()]);
    let data = String::from_utf8_lossy(&sent[0].data);
    assert!(data.contains("mailto:ada@example.com"), "{data}");
    let items = f.items(&work_path);
    assert!(items
        .values()
        .any(|v| String::from_utf8_lossy(v).contains("PARTSTAT=ACCEPTED:mailto:ada@example.com")));
}

/// Review M1 (security): a meeting in Ada's calendar that does not name her
/// (it came to a list) is answered there only with `answerAsSelf`.
#[tokio::test]
async fn answering_in_the_calendar_as_your_address_is_a_deliberate_choice() {
    let (f, work_path, fakes, s) = start().await;
    f.put_event(
        &work_path,
        "all-hands.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\n\
UID:all-hands\r\nDTSTAMP:20261101T000000Z\r\nSEQUENCE:0\r\nSUMMARY:All Hands\r\n\
DTSTART:20261126T130000Z\r\nDTEND:20261126T140000Z\r\n\
ORGANIZER;CN=Mira:mailto:mira@example.com\r\n\
ATTENDEE;CUTYPE=GROUP;PARTSTAT=NEEDS-ACTION:mailto:all-staff@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    let event = event_of(&mut c, "All Hands").await.expect("shown");
    let id = event["eventId"].as_str().unwrap().to_owned();
    let details = c.get(&format!("{CALENDARS}/events/{id}")).await.json();
    assert_eq!(details["role"], "attendee", "{details}");
    let answer = format!("{CALENDARS}/events/{id}/answer");
    let writes = f.writes().len();
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "revision": details["revision"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "answerAsSelf", "{}", r.body);
    assert_eq!(f.writes().len(), writes, "nothing written");
    // Chosen: answered as Ada's own address (never another one).
    let r = c
        .post(
            &answer,
            &json!({ "answer": "accepted", "revision": details["revision"],
                "answerAsSelf": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let stored = String::from_utf8(f.items(&work_path)["all-hands.ics"].clone()).unwrap();
    assert!(stored.contains("mailto:ada@example.com"), "{stored}");
    assert_eq!(
        fakes.smtp.messages().len(),
        0,
        "the server sends it, not WeMailIt"
    );
}

/// Ada's daily stand-up of Mira's that WeMailIt answers for (it came from
/// mail: `SCHEDULE-AGENT=CLIENT`), 23 to 27 Nov.
const STANDUP: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261101T000000Z\r\nSEQUENCE:0\r\nSUMMARY:Stand-up\r\n\
DTSTART:20261123T090000Z\r\nDTEND:20261123T091500Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\n\
ORGANIZER;CN=Mira;SCHEDULE-AGENT=CLIENT:mailto:mira@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:ada@example.com\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";

/// Meetings D2: Mira cancels one day; Remove This Day From My Calendar
/// leaves it out of Ada's copy and sends nothing.
#[tokio::test]
async fn a_cancelled_day_is_removed_from_the_series_only() {
    let (f, work_path, fakes, s) = start().await;
    f.put_event(&work_path, "standup.ics", STANDUP);
    let cancel = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:CANCEL\r\n\
                  BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261120T080000Z\r\nSEQUENCE:1\r\n\
                  RECURRENCE-ID:20261125T090000Z\r\nSTATUS:CANCELLED\r\nSUMMARY:Stand-up\r\n\
                  DTSTART:20261125T090000Z\r\nDTEND:20261125T091500Z\r\n\
                  ORGANIZER;CN=Mira:mailto:mira@example.com\r\n\
                  ATTENDEE:mailto:ada@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR";
    fakes.imap.add_raw_message(
        "INBOX",
        &invitation_mail(
            "day1",
            "Mira <mira@example.com>",
            "Cancelled: Stand-up",
            "CANCEL",
            cancel,
        ),
    );
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    let message = message_of(&mut c, &account, "Cancelled: Stand-up").await;
    let card = c
        .get(&format!("/api/v1/mail/messages/{message}/invitation"))
        .await
        .json()["invitation"]
        .clone();
    assert_eq!(card["occurrence"], true, "{card}");
    assert_eq!(card["kind"], "cancel");
    assert_eq!(card["actions"]["remove"], true, "{card}");
    let r = c
        .post(
            &format!("/api/v1/mail/messages/{message}/invitation/remove"),
            &json!({ "revision": card["event"]["revision"], "confirmUnverified": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(r.json()["reply"], "not_sent");
    let kept = String::from_utf8_lossy(&f.items(&work_path)["standup.ics"]).into_owned();
    assert!(kept.contains("RRULE:FREQ=DAILY;COUNT=5"), "{kept}");
    assert!(
        kept.lines()
            .any(|l| l.starts_with("EXDATE") && l.contains("20261125T090000Z")),
        "{kept}"
    );
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing sent");
}

/// Meetings D6: Ada's own meeting with people is put back only with
/// `inviteAgain`; the list says how many people that invites.
#[tokio::test]
async fn putting_back_a_meeting_with_people_is_asked_first() {
    let (f, work_path, fakes, s) = start().await;
    f.put_event(
        &work_path,
        "planning.ics",
        b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\n\
          UID:planning\r\nDTSTAMP:20261101T000000Z\r\nSEQUENCE:0\r\nSUMMARY:Planning\r\n\
          DTSTART:20261126T100000Z\r\nDTEND:20261126T110000Z\r\n\
          ORGANIZER:mailto:ada@example.com\r\n\
          ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:cy@example.com\r\n\
          ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:dee@example.com\r\n\
          END:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let (mut c, account) = mailbox_user(&s).await;
    synced(&mut c, &account).await;
    for summary in ["Planning", "Review"] {
        let ev = event_of(&mut c, summary).await.unwrap();
        let id = ev["eventId"].as_str().unwrap().to_owned();
        let details = c.get(&format!("{CALENDARS}/events/{id}")).await.json();
        let r = c
            .post(
                &format!("{CALENDARS}/events/{id}/delete"),
                &json!({ "revision": details["revision"], "series": true, "tell": false }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let deleted = c.get(&format!("{CALENDARS}/deleted")).await.json();
    let items = deleted["items"].as_array().unwrap();
    let planning = items.iter().find(|i| i["summary"] == "Planning").unwrap();
    let review = items.iter().find(|i| i["summary"] == "Review").unwrap();
    assert_eq!(planning["people"], 2, "{planning}");
    assert_eq!(planning["invited"], false);
    assert_eq!(review["people"], 0, "{review}");
    assert_eq!(review["invited"], true);
    assert_eq!(review["yourAnswer"], "needs_action", "{review}");
    assert_eq!(review["answersByWemailit"], false);
    let restore = format!("{CALENDARS}/deleted/restore");
    let writes = f.writes().len();
    let r = c
        .post(&restore, &json!({ "ids": [planning["id"], review["id"]] }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "inviteAgain", "{}", r.body);
    assert_eq!(f.writes().len(), writes, "nothing put back");
    // Someone else's meeting alone needs no question.
    let r = c.post(&restore, &json!({ "ids": [review["id"]] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .post(
            &restore,
            &json!({ "ids": [planning["id"]], "inviteAgain": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);
    assert!(f.items(&work_path).contains_key("planning.ics"));
    assert_eq!(fakes.smtp.messages().len(), 0, "WeMailIt sends nothing");
}
