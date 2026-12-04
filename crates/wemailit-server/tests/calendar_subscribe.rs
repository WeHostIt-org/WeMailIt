//! Calendars subscribed by address and calendar files imported
//! (`/api/v1/mail/accounts/{accountId}/calendars/subscriptions`,
//! `/mail/calendars/{calendarId}/subscription...`,
//! `/mail/calendars/{calendarId}/import`, `/mail/calendars/imports/...`),
//! against the engine's fake IMAP and SMTP servers and its fake DAV server
//! (SOGo-shaped), all on 127.0.0.1. A subscription actually read from a site
//! is covered by the engine's own tests (`dav/calendar_subscribe_tests.rs`,
//! against a fake https site): here nothing is ever fetched, every address
//! is refused before anything is asked.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeContacts;

const CALENDARS: &str = "/api/v1/mail/calendars";
/// November 2026 (UTC).
const NOVEMBER: &str = "/api/v1/mail/calendars/events?from=1793491200&to=1796083200&timeZone=UTC";

const MEETING: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:board\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Board\r\n\
DTSTART:20261126T130000Z\r\nDTEND:20261126T140000Z\r\n\
ORGANIZER:mailto:mira@example.com\r\nATTENDEE:mailto:someone@example.com\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";

/// A file from elsewhere: the board meeting (already in Work), an offsite
/// with three people, and yoga.
const FILE: &[u8] =
    b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Elsewhere//EN\r\nMETHOD:REQUEST\r\n\
BEGIN:VEVENT\r\nUID:board\r\nDTSTART:20261126T130000Z\r\nSUMMARY:Board (theirs)\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:offsite-9\r\nDTSTART:20261118T090000Z\r\nDTEND:20261118T170000Z\r\n\
SUMMARY:Team Offsite\r\nLOCATION:Harbour House\r\nORGANIZER:mailto:boss@example.org\r\n\
ATTENDEE:mailto:ada@example.org\r\nATTENDEE:mailto:ben@example.org\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:yoga-3\r\nDTSTART:20261119T180000Z\r\nDTEND:20261119T190000Z\r\n\
SUMMARY:Yoga\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// A calendar service with "Work" (writable: a meeting) and "Team"
/// (read-only, empty).
async fn service(user: &str, password: &str) -> (FakeContacts, String) {
    let f = FakeContacts::start(user, password).await;
    let work = f.add_calendar("work", "Work", None);
    f.put_event(&work, "board.ics", MEETING);
    let team = f.add_calendar("team", "Team", None);
    f.set_read_only(&team);
    (f, work)
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    (c, accounts[0]["id"].as_str().unwrap().to_owned())
}

/// Syncs the account's calendars (showing every one) and returns the list.
async fn synced(c: &mut Client<'_>, account: &str) -> Value {
    let path = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    for round in 0..2 {
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        for _ in 0..200 {
            if c.get(&path).await.json()["state"] == "finished" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        if round == 0 {
            let list = c.get(CALENDARS).await.json();
            for cal in list["accounts"][0]["calendars"].as_array().unwrap() {
                let id = cal["id"].as_str().unwrap();
                c.post(
                    &format!("/api/v1/mail/calendars/{id}/shown"),
                    &json!({ "shown": true }),
                )
                .await;
            }
        }
    }
    c.get(CALENDARS).await.json()
}

fn calendar_id(list: &Value, name: &str) -> String {
    list["accounts"][0]["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn read_file(c: &mut Client<'_>, calendar: &str, file: &[u8]) -> common::Res {
    c.send_bytes(
        Method::POST,
        &format!("{CALENDARS}/{calendar}/import?fileName=C%3A%5Cfakepath%5Cplans.ics"),
        Some(("text/calendar; charset=utf-8", file.to_vec())),
        &[],
    )
    .await
}

async fn audit(s: &TestServer) -> Vec<(String, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, details FROM audit_log WHERE action LIKE 'mail.calendar_%' \
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|(a, d)| (a, serde_json::from_str(&d).unwrap()))
                .collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_file_is_previewed_then_imported_without_people_and_never_twice() {
    let (f, work_path) = service(ADA, ADA_PASSWORD).await;
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let work = calendar_id(&list, "Work");
    let team = calendar_id(&list, "Team");

    // Read and previewed for Work: the board meeting is already there.
    let r = read_file(&mut c, &work, FILE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let preview = r.json();
    assert_eq!(preview["fileName"], "plans.ics", "{preview}");
    assert_eq!(preview["calendarId"], work.as_str());
    let token = preview["token"].as_str().unwrap().to_owned();
    let states: Vec<(&str, &str)> = preview["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["uid"].as_str().unwrap(), e["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        states,
        [
            ("board", "already_there"),
            ("offsite-9", "new"),
            ("yoga-3", "new")
        ]
    );
    assert_eq!(preview["events"][1]["people"], 3);
    assert_eq!(preview["events"][1]["location"], "Harbour House");
    // Nothing is written by a preview.
    assert_eq!(f.items(&work_path).len(), 1);

    // Add To: a read-only calendar is refused.
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/preview"),
            &json!({ "calendarId": team }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_action_refused");
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/events"),
            &json!({ "calendarId": team, "uids": ["yoga-3"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // A batch: 1 to 50 identities.
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/events"),
            &json!({ "calendarId": work, "uids": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let many: Vec<String> = (0..51).map(|i| format!("u{i}")).collect();
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/events"),
            &json!({ "calendarId": work, "uids": many }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // Imported: the board meeting is skipped, the offsite goes in without
    // people, an identity not in the file is unreadable.
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/events"),
            &json!({ "calendarId": work, "uids": ["board", "offsite-9", "yoga-3", "nope"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["results"],
        json!([
            { "uid": "board", "result": "already_there" },
            { "uid": "offsite-9", "result": "added" },
            { "uid": "yoga-3", "result": "added" },
            { "uid": "nope", "result": "unreadable" },
        ])
    );
    let items = f.items(&work_path);
    assert_eq!(items.len(), 3, "{:?}", items.keys());
    let offsite = items
        .values()
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .find(|v| v.contains("Team Offsite"))
        .unwrap();
    assert!(!offsite.contains("ATTENDEE"), "{offsite}");
    assert!(!offsite.contains("ORGANIZER"), "{offsite}");
    assert!(!offsite.contains("METHOD"), "{offsite}");
    assert!(offsite.contains("UID:offsite-9"), "{offsite}");
    // The board meeting there is untouched.
    let board = items
        .values()
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .find(|v| v.contains("UID:board"))
        .unwrap();
    assert!(board.contains("SUMMARY:Board\r\n"), "{board}");

    // Imported again: never twice.
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/events"),
            &json!({ "calendarId": work, "uids": ["offsite-9"] }),
        )
        .await;
    assert_eq!(
        r.json()["results"],
        json!([{ "uid": "offsite-9", "result": "already_there" }])
    );
    assert_eq!(f.items(&work_path).len(), 3);

    // An imported event shows and deletes as usual, to Recently Deleted.
    let range = c.get(NOVEMBER).await.json();
    let yoga = range["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["summary"] == "Yoga")
        .unwrap_or_else(|| panic!("{range}"))
        .clone();
    let editor = c
        .get(&format!(
            "{CALENDARS}/events/{}/editor",
            yoga["eventId"].as_str().unwrap()
        ))
        .await
        .json();
    let r = c
        .post(
            &format!(
                "{CALENDARS}/events/{}/delete",
                yoga["eventId"].as_str().unwrap()
            ),
            &json!({ "revision": editor["revision"], "series": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "deleted", "{}", r.body);
    let deleted = c.get(&format!("{CALENDARS}/deleted")).await.json();
    assert_eq!(deleted["items"][0]["summary"], "Yoga", "{deleted}");

    // Forgotten: the token is no longer found.
    let r = c
        .send(
            Method::DELETE,
            &format!("{CALENDARS}/imports/{token}"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/preview"),
            &json!({ "calendarId": work }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // The audit counts, never a title, a place or a file name.
    let entries = audit(&s).await;
    let imported: Vec<&Value> = entries
        .iter()
        .filter(|(a, _)| a == "mail.calendar_events_imported")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(imported.len(), 1, "{entries:?}");
    assert_eq!(imported[0]["count"], 2);
    let all = format!("{entries:?}");
    for secret in ["Offsite", "Harbour", "Yoga", "plans", "boss@"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[tokio::test]
async fn files_are_refused_by_type_size_and_content_and_tokens_stay_with_their_person() {
    let (dav, _) = service(ADA, ADA_PASSWORD).await;
    let (_fakes, s) = mailfake::start_with_contacts(&dav).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let work = calendar_id(&list, "Work");
    let team = calendar_id(&list, "Team");
    let path = format!("{CALENDARS}/{work}/import");

    // Not sent as a calendar.
    let r = c
        .send_bytes(
            Method::POST,
            &path,
            Some(("application/octet-stream", FILE.to_vec())),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);
    // Over 5 MB: refused while it is read.
    let mut big = FILE.to_vec();
    big.resize(5 * 1024 * 1024 + 1, b' ');
    let r = c
        .send_bytes(Method::POST, &path, Some(("text/calendar", big)), &[])
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    // Not a calendar.
    let r = read_file(&mut c, &work, b"<html><body>Not a calendar</body></html>").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["code"], "mail_action_refused");
    // More than 2,000 events.
    let mut many = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\n".to_vec();
    for i in 0..2001 {
        many.extend_from_slice(
            format!("BEGIN:VEVENT\r\nUID:e{i}\r\nDTSTART:20261101T090000Z\r\nEND:VEVENT\r\n")
                .as_bytes(),
        );
    }
    many.extend_from_slice(b"END:VCALENDAR\r\n");
    let r = read_file(&mut c, &work, &many).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // Into a read-only calendar.
    let r = read_file(&mut c, &team, FILE).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // Ada's file is not Bea's: Bea gets the same 404 as for no file.
    let r = read_file(&mut c, &work, FILE).await;
    let token = r.json()["token"].as_str().unwrap().to_owned();
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    for t in [token.as_str(), "0123456789abcdef0123456789abcdef"] {
        let r = b
            .send(
                Method::DELETE,
                &format!("{CALENDARS}/imports/{t}"),
                None,
                &[],
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    }
    // Ada still has it.
    let r = c
        .post(
            &format!("{CALENDARS}/imports/{token}/preview"),
            &json!({ "calendarId": work }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn addresses_off_the_public_internet_are_refused_and_nothing_is_kept() {
    let (f, _) = service(ADA, ADA_PASSWORD).await;
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let before = synced(&mut c, &account).await;
    let path = format!("/api/v1/mail/accounts/{account}/calendars/subscriptions");

    for (address, problem) in [
        ("http://calendar.example.net/holidays.ics", "not_https"),
        ("ftp://calendar.example.net/holidays.ics", "not_https"),
        ("https://127.0.0.1/holidays.ics", "private_address"),
        ("webcal://10.0.0.1/holidays.ics", "private_address"),
        ("https://192.168.1.20/holidays.ics", "private_address"),
        (
            "https://169.254.169.254/latest/meta-data/",
            "private_address",
        ),
        ("https://[::1]/holidays.ics", "private_address"),
        ("https://[fd00::1]/holidays.ics", "private_address"),
        (
            "https://calendar.example.net:8443/holidays.ics",
            "not_allowed",
        ),
        (
            "https://me:secret@calendar.example.net/holidays.ics",
            "not_allowed",
        ),
    ] {
        let r = c.post(&path, &json!({ "address": address })).await;
        assert_eq!(r.status, StatusCode::OK, "{address}: {}", r.body);
        assert_eq!(r.json()["outcome"], "refused", "{address}: {}", r.body);
        assert_eq!(r.json()["problem"], problem, "{address}: {}", r.body);
        assert!(r.json()["calendar"].is_null());
    }
    let r = c
        .post(&path, &json!({ "address": "https://10.0.0.1/x.ics" }))
        .await;
    assert_eq!(
        r.json()["message"],
        "Only https addresses on the internet can be used. This one is on a private network."
    );

    // Field checks.
    for body in [
        json!({ "address": "" }),
        json!({ "address": "https://calendar.example.net/x.ics", "refresh": "hourly" }),
        json!({ "address": "https://calendar.example.net/x.ics", "name": "x".repeat(81) }),
        json!({ "address": format!("https://calendar.example.net/{}", "a".repeat(2050)) }),
    ] {
        let r = c.post(&path, &body).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
    let r = c
        .post(
            &path,
            &json!({ "address": "https://x.example/", "extra": 1 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // Nothing kept, nothing removed.
    assert_eq!(c.get(CALENDARS).await.json(), before);
    let removed = c.get(&format!("{CALENDARS}/subscriptions/removed")).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert_eq!(removed.json()["subscriptions"], json!([]));
    // A calendar on the mail server is no subscription.
    let work = calendar_id(&before, "Work");
    for (method, p) in [
        (
            Method::POST,
            format!("{CALENDARS}/{work}/subscription/refresh"),
        ),
        (Method::DELETE, format!("{CALENDARS}/{work}/subscription")),
        (
            Method::POST,
            format!("{CALENDARS}/{work}/subscription/restore"),
        ),
    ] {
        let r = c.send(method.clone(), &p, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {p}: {}", r.body);
    }
    let r = c
        .put(
            &format!("{CALENDARS}/{work}/subscription"),
            &json!({ "name": "Mine" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(audit(&s).await, Vec::new());
}
