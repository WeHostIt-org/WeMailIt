//! Export As Calendar File (`POST /api/v1/mail/calendars/{calendarId}/export`,
//! calendar-export-save-all.html), against the engine's fake mail servers
//! and its fake DAV server (SOGo-shaped), all on 127.0.0.1. How the file is
//! joined is tested in the engine (`calendar/export_tests.rs`,
//! `dav/calendar_export_tests.rs`); who may export what, the subscriptions
//! and the limits also in `tests/mail_security.rs`.

mod common;

use axum::http::{header, Method, StatusCode};
use common::feed_site::start;
use common::mailfake::{ADA, ADA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeContacts;

const CALENDARS: &str = "/api/v1/mail/calendars";

/// A weekly series in Berlin time (Mondays, 5 January to 23 February 2026),
/// with WeMailIt's own line.
const STANDUP: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\n\
TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Standup\r\n\
DTSTART;TZID=Europe/Berlin:20260105T090000\r\nDTEND;TZID=Europe/Berlin:20260105T091500\r\n\
RRULE:FREQ=WEEKLY;UNTIL=20260223T080000Z\r\nX-WEMAILIT-ADDED-FROM:message-1\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";

/// A meeting with someone invited, in November 2026.
const BOARD: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:board\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Board Secrets\r\n\
DTSTART:20261126T130000Z\r\nDTEND:20261126T140000Z\r\n\
ORGANIZER:mailto:mira@example.com\r\nATTENDEE:mailto:someone@example.com\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";

/// A one-hour event on `day` (`YYYYMMDD`), `pad` bytes of description.
fn plain(uid: &str, day: &str, pad: usize) -> Vec<u8> {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20260101T000000Z\r\nSUMMARY:{uid}\r\nDTSTART:{day}T090000Z\r\n\
         DURATION:PT1H\r\nDESCRIPTION:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        "x".repeat(pad)
    )
    .into_bytes()
}

/// More events than one page the engine reads at once (8), on either
/// store.
const MORE_THAN_A_PAGE: usize = 10;

async fn service() -> (FakeContacts, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let work = f.add_calendar("work", "Work: Plans", None);
    f.put_event(&work, "standup.ics", STANDUP);
    f.put_event(&work, "board.ics", BOARD);
    let many = f.add_calendar("many", "Many", None);
    for i in 0..MORE_THAN_A_PAGE {
        f.put_event(
            &many,
            &format!("m{i}.ics"),
            &plain(&format!("m{i}"), "20260310", 10),
        );
    }
    let team = f.add_calendar("team", "Team", None);
    f.set_read_only(&team);
    f.put_event(&team, "board.ics", BOARD);
    f.add_calendar("empty", "Empty", None);
    (f, work)
}

async fn signed_in(s: &TestServer) -> (Client<'_>, Value) {
    let mut c = s.client();
    let r = c.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let account = c.first_account().await;
    let path = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    for round in 0..2 {
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        c.sync_finished(&path).await;
        if round == 0 {
            let list = c.get(CALENDARS).await.json();
            for cal in list["accounts"][0]["calendars"].as_array().unwrap() {
                let id = cal["id"].as_str().unwrap();
                c.post(
                    &format!("{CALENDARS}/{id}/shown"),
                    &json!({ "shown": true }),
                )
                .await;
            }
        }
    }
    let list = c.get(CALENDARS).await.json();
    (c, list)
}

fn calendar_id(list: &Value, name: &str) -> String {
    list["accounts"][0]["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("{name} in {list}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn audit(s: &TestServer) -> Vec<String> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT details FROM audit_log WHERE action = 'mail.calendar_exported' \
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| r.get::<String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn a_calendar_is_exported_whole_or_by_dates_from_the_stored_copy() {
    let (f, work_path) = service().await;
    let (_fakes, s) = start(&f, None).await;
    let (mut c, list) = signed_in(&s).await;
    let work = calendar_id(&list, "Work: Plans");
    let team = calendar_id(&list, "Team");
    let empty = calendar_id(&list, "Empty");
    let export = format!("{CALENDARS}/{work}/export");

    // Every event: one file, each event as stored, WeMailIt's own line out.
    let r = c.post(&export, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(r.headers[header::CONNECTION], "close");
    let file = r.json();
    // The name is cleaned with the rule for names offered for saving.
    assert_eq!(file["fileName"], "Work_ Plans.ics", "{file}");
    assert_eq!(
        (file["count"].as_u64(), file["skipped"].as_u64()),
        (Some(2), Some(0))
    );
    let ics = file["ics"].as_str().unwrap();
    assert!(
        ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"),
        "{ics}"
    );
    assert_eq!(ics.matches("BEGIN:VCALENDAR").count(), 1);
    assert_eq!(ics.matches("BEGIN:VTIMEZONE").count(), 1);
    assert!(ics.contains("RRULE:FREQ=WEEKLY;UNTIL=20260223T080000Z\r\n"));
    assert!(ics.contains("ATTENDEE:mailto:someone@example.com\r\n"));
    assert!(!ics.contains("X-WEMAILIT-"), "{ics}");

    // Only these dates: a Monday of the series between them brings it whole.
    let dates =
        |from: &str, to: &str| json!({ "from": from, "to": to, "timeZone": "Europe/Berlin" });
    let r = c.post(&export, &dates("2026-02-01", "2026-02-10")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let file = r.json();
    assert_eq!(file["fileName"], "Work_ Plans 2026-02-01 to 2026-02-10.ics");
    assert_eq!(file["count"], 1, "{file}");
    assert!(file["ics"].as_str().unwrap().contains("UID:standup"));
    // No event between the dates: no file.
    let r = c.post(&export, &dates("2026-07-01", "2026-07-31")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        (r.json()["count"].as_u64(), r.json()["ics"].as_str()),
        (Some(0), Some(""))
    );
    // A calendar with nothing in it.
    let r = c
        .post(&format!("{CALENDARS}/{empty}/export"), &json!({}))
        .await;
    assert_eq!(r.json()["count"], 0, "{}", r.body);

    // A read-only calendar shared with you is exported too.
    let r = c
        .post(&format!("{CALENDARS}/{team}/export"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["count"], 1);

    // Dates that are not days, the wrong way round, too far apart, an
    // unknown zone, or only some of the three: the field is named.
    for (body, field) in [
        (dates("1 Feb", "2026-02-10"), "from"),
        (dates("2026-02-10", "2026-02-01"), "to"),
        (dates("2026-01-01", "2037-01-01"), "to"),
        (
            json!({ "from": "2026-01-01", "to": "2026-01-02", "timeZone": "Mars/Olympus" }),
            "timeZone",
        ),
        (
            json!({ "from": "2026-01-01", "to": "2026-01-02" }),
            "timeZone",
        ),
        (json!({ "to": "2026-01-02" }), "from"),
    ] {
        let r = c.post(&export, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert_eq!(r.json()["code"], "validation_failed", "{}", r.body);
        assert_eq!(r.json()["fields"][0]["field"], field, "{body}: {}", r.body);
    }
    // Unknown fields and a body that is not JSON.
    let r = c.post(&export, &json!({ "everything": true })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = c
        .send_bytes(
            Method::POST,
            &export,
            Some(("text/plain", b"{}".to_vec())),
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);

    // Nothing was changed on the mail server.
    assert_eq!(f.items(&work_path).len(), 2);

    // Audited with the calendar and the counts, never a name or an event.
    let entries = audit(&s).await;
    assert_eq!(entries.len(), 5, "{entries:?}");
    let all = entries.join("\n");
    assert!(
        all.contains("\"dates\":true") && all.contains("\"dates\":false"),
        "{all}"
    );
    for secret in ["Work", "Plans", "Standup", "Board", "someone@", "mira@"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[tokio::test]
async fn every_page_is_read_and_a_hidden_calendar_is_not_found() {
    let (f, _) = service().await;
    let (_fakes, s) = start(&f, None).await;
    let (mut c, list) = signed_in(&s).await;
    let team = calendar_id(&list, "Team");

    // More events than one page of the stored copy: every page is read
    // (on PostgreSQL too), whole and by dates.
    let many = calendar_id(&list, "Many");
    let r = c
        .post(&format!("{CALENDARS}/{many}/export"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["count"], MORE_THAN_A_PAGE, "{}", r.body);
    let r = c
        .post(
            &format!("{CALENDARS}/{many}/export"),
            &json!({ "from": "2026-03-10", "to": "2026-03-10", "timeZone": "Europe/Berlin" }),
        )
        .await;
    assert_eq!(r.json()["count"], MORE_THAN_A_PAGE, "{}", r.body);

    // A hidden calendar holds nothing: the same 404 as one that does not
    // exist, before the body is read.
    let none = c
        .post(&format!("{CALENDARS}/987654321/export"), &json!({}))
        .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND, "{}", none.body);
    let r = c
        .post(
            &format!("{CALENDARS}/{team}/shown"),
            &json!({ "shown": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for body in [json!({}), json!({ "spy": true })] {
        let r = c.post(&format!("{CALENDARS}/{team}/export"), &body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
        assert_eq!(r.body, none.body);
    }
}

#[tokio::test]
async fn a_calendar_over_16_mb_is_refused_and_its_download_slot_comes_back() {
    // About 18 MB of events (each under the 2 MB a stored item may be).
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let big = f.add_calendar("big", "Big", None);
    for i in 0..10 {
        f.put_event(
            &big,
            &format!("b{i}.ics"),
            &plain(&format!("b{i}"), "20260310", 1_800_000),
        );
    }
    let small = f.add_calendar("small", "Small", None);
    f.put_event(&small, "s.ics", &plain("s", "20260310", 10));
    let (_fakes, s) = start(&f, None).await;
    let (mut c, list) = signed_in(&s).await;
    let big = calendar_id(&list, "Big");
    let small = calendar_id(&list, "Small");
    // Each refusal gives its download slot back (two per person): a third
    // in a row is refused for its size again, never "busy".
    for _ in 0..3 {
        let r = c
            .post(&format!("{CALENDARS}/{big}/export"), &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
        assert_eq!(r.json()["code"], "payload_too_large", "{}", r.body);
        assert!(!r.body.contains("BEGIN:"), "nothing of the file is sent");
    }
    let r = c
        .post(&format!("{CALENDARS}/{small}/export"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["count"], 1, "{}", r.body);
    // Only the export that was made is audited.
    assert_eq!(audit(&s).await.len(), 1);
}
