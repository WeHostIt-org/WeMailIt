//! Calendars, round two: adding, changing and deleting events
//! (`/api/v1/mail/calendars/{calendarId}/events`,
//! `/mail/calendars/events/{eventId}`, `.../editor`, `.../delete`),
//! Recently Deleted, Settings → Calendar and reminders, against the
//! engine's fake IMAP and SMTP servers and its fake DAV server (SOGo-shaped),
//! all on 127.0.0.1.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};

const CALENDARS: &str = "/api/v1/mail/calendars";
/// November 2026 (UTC).
const NOVEMBER: &str =
    "/api/v1/mail/calendars/events?from=1793491200&to=1796083200&timeZone=Europe%2FBerlin";

const STANDUP: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Inverse inc.//SOGo//EN\r\n\
BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Standup\r\n\
DTSTART;TZID=Europe/Berlin:20261102T090000\r\nDTEND;TZID=Europe/Berlin:20261102T091500\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\nX-SOGO-SECRET-NOTE:kept as is\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

const DENTIST: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:dentist\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Dentist\r\n\
DTSTART:20261127T080000Z\r\nDTEND:20261127T090000Z\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

const MEETING: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n\
BEGIN:VEVENT\r\nUID:board\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Board\r\n\
DTSTART:20261126T130000Z\r\nDTEND:20261126T140000Z\r\n\
ORGANIZER:mailto:mira@example.com\r\nATTENDEE:mailto:someone@example.com\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";

/// A calendar service with "Work" (writable: a weekly stand-up, a meeting)
/// and "Team" (read-only: a dentist appointment with a reminder).
async fn service(user: &str, password: &str) -> (FakeContacts, String, String) {
    let f = FakeContacts::start(user, password).await;
    let work = f.add_calendar("work", "Work", None);
    f.put_event(&work, "standup.ics", STANDUP);
    f.put_event(&work, "board.ics", MEETING);
    let team = f.add_calendar("team", "Team", None);
    f.set_read_only(&team);
    f.put_event(&team, "dentist.ics", DENTIST);
    (f, work, team)
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.get("/api/v1/mail/accounts").await;
    let accounts = r.json();
    let id = accounts[0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no account: {} {}", r.status, r.body))
        .to_owned();
    (c, id)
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
            // Read-only calendars start hidden: show them all.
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

/// The event id and occurrence of the first occurrence titled `summary`.
async fn event_of(c: &mut Client<'_>, summary: &str) -> (String, i64) {
    let range = c.get(NOVEMBER).await.json();
    let o = range["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["summary"] == summary)
        .unwrap_or_else(|| panic!("{summary} in {range}"))
        .clone();
    let key = o["key"].as_str().unwrap();
    let occurrence = key.split_once('@').unwrap().1.parse().unwrap();
    (o["eventId"].as_str().unwrap().to_owned(), occurrence)
}

fn new_fields(summary: &str) -> Value {
    json!({
        "summary": summary,
        "startDate": "2026-11-25", "startTime": "10:00",
        "endDate": "2026-11-25", "endTime": "11:00",
        "startZone": "Europe/Berlin", "endZone": "Europe/Berlin",
        "repeat": { "kind": "none" },
        "reminder": 15
    })
}

/// `unix` seconds as an iCalendar UTC date-time (civil from days).
fn utc(unix: i64) -> String {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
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
async fn events_are_added_changed_deleted_and_restored() {
    let (f, work_path, _) = service(ADA, ADA_PASSWORD).await;
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let work = calendar_id(&list, "Work");
    let team = calendar_id(&list, "Team");

    // A new event.
    let r = c
        .post(
            &format!("{CALENDARS}/{work}/events"),
            &json!({ "fields": new_fields("Planning") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["outcome"], "saved");
    assert_eq!(saved["kept"], true);
    assert_eq!(saved["current"]["fields"]["summary"], "Planning");
    assert_eq!(saved["current"]["editable"], true);
    let planning = saved["eventId"].as_str().unwrap().to_owned();
    assert_eq!(event_of(&mut c, "Planning").await.0, planning);

    // Changed: only its lines; the editor's starting values come from the
    // stored item.
    let editor = c
        .get(&format!("{CALENDARS}/events/{planning}/editor"))
        .await
        .json();
    let mut fields = editor["fields"].clone();
    fields["location"] = json!("Room 4");
    let r = c
        .put(
            &format!("{CALENDARS}/events/{planning}"),
            &json!({ "revision": editor["revision"], "base": editor["fields"], "fields": fields }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(r.json()["current"]["fields"]["location"], "Room 4");
    // The old revision again: changed elsewhere, nothing written.
    let writes = f.writes().len();
    let r = c
        .put(
            &format!("{CALENDARS}/events/{planning}"),
            &json!({ "revision": editor["revision"], "base": editor["fields"], "fields": editor["fields"] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "changed", "{}", r.body);
    assert_eq!(r.json()["current"]["fields"]["location"], "Room 4");
    assert_eq!(f.writes().len(), writes);
    // Saved without a change: nothing written, nothing recorded.
    let current = r.json()["current"].clone();
    let r = c
        .put(
            &format!("{CALENDARS}/events/{planning}"),
            &json!({ "revision": current["revision"], "base": current["fields"], "fields": current["fields"] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(f.writes().len(), writes);

    // One occurrence of the series: This Event Only.
    let (standup, occurrence) = event_of(&mut c, "Standup").await;
    let editor = c
        .get(&format!(
            "{CALENDARS}/events/{standup}/editor?occurrence={occurrence}"
        ))
        .await
        .json();
    assert_eq!(editor["scope"], "occurrence", "{editor}");
    let mut fields = editor["fields"].clone();
    fields["summary"] = json!("Standup (moved)");
    let r = c
        .put(
            &format!("{CALENDARS}/events/{standup}"),
            &json!({ "occurrence": occurrence, "revision": editor["revision"],
                     "base": editor["fields"], "fields": fields }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let stored = String::from_utf8(f.items(&work_path)["standup.ics"].clone()).unwrap();
    assert!(stored.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261102T090000"));
    assert!(stored.contains("X-SOGO-SECRET-NOTE:kept as is\r\n"));

    // Changes to meetings organized by someone else and to read-only
    // calendars are refused, nothing written. Such a meeting can be deleted
    // (round three), but only over its version.
    let writes = f.writes().len();
    let (board, _) = event_of(&mut c, "Board").await;
    let editor = c
        .get(&format!("{CALENDARS}/events/{board}/editor"))
        .await
        .json();
    assert_eq!(editor["editable"], false);
    assert_eq!(editor["notEditable"], "meeting");
    let r = c
        .post(
            &format!("{CALENDARS}/events/{board}/delete"),
            &json!({ "revision": "\"x\"", "series": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "changed");
    let r = c
        .post(
            &format!("{CALENDARS}/{team}/events"),
            &json!({ "fields": new_fields("Nope") }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(f.writes().len(), writes);

    // Deleted with a copy kept, then restored.
    let editor = c
        .get(&format!("{CALENDARS}/events/{planning}/editor"))
        .await
        .json();
    let r = c
        .post(
            &format!("{CALENDARS}/events/{planning}/delete"),
            &json!({ "revision": editor["revision"], "series": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "deleted", "{}", r.body);
    let copy = r.json()["deletedId"].as_str().unwrap().to_owned();
    let deleted = c.get(&format!("{CALENDARS}/deleted")).await.json();
    assert_eq!(deleted["items"][0]["summary"], "Planning");
    let r = c
        .post(
            &format!("{CALENDARS}/deleted/restore"),
            &json!({ "ids": [copy] }),
        )
        .await;
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);

    // Field problems: nothing written.
    let mut bad = new_fields("");
    bad["endTime"] = json!("09:00");
    let r = c
        .post(
            &format!("{CALENDARS}/{work}/events"),
            &json!({ "fields": bad }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let fields = r.field_errors();
    assert!(fields.iter().any(|f| f == "summary"), "{}", r.body);
    assert!(fields.iter().any(|f| f == "endTime"), "{}", r.body);

    // The audit names the account and calendar, never a title.
    let entries = audit(&s).await;
    let actions: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.calendar_event_created",
            "mail.calendar_event_changed",
            "mail.calendar_event_changed",
            "mail.calendar_event_deleted",
            "mail.calendar_event_created",
        ]
    );
    assert_eq!(entries[0].1["method"], "mailbox_login");
    assert_eq!(entries[0].1["calendar"].to_string(), work);
    assert_eq!(entries[0].1["scope"], "single");
    assert_eq!(entries[2].1["scope"], "occurrence");
    assert_eq!(entries[3].1["outcome"], "deleted");
    assert_eq!(entries[3].1["copy"], true);
    let all = format!("{entries:?}");
    for secret in ["Planning", "Room", "Standup"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

/// Moving and copying events between calendars: by the mail server's
/// `MOVE` first, else copied, checked and removed; a copy has no people
/// and a new identity; read-only calendars and the same calendar refused.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn events_move_and_copy_between_calendars() {
    let (f, work_path, team_path) = service(ADA, ADA_PASSWORD).await;
    let home_path = f.add_calendar("home", "Home", None);
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let (work, team, home) = (
        calendar_id(&list, "Work"),
        calendar_id(&list, "Team"),
        calendar_id(&list, "Home"),
    );
    let transfer = |e: &str| format!("{CALENDARS}/events/{e}/transfer");

    // The stand-up series moves to Home by the server's MOVE; the copy kept
    // while it moves is gone once the move is known (nothing under Recently
    // Deleted, nothing open).
    let (standup, _) = event_of(&mut c, "Standup").await;
    let editor = c
        .get(&format!("{CALENDARS}/events/{standup}/editor"))
        .await
        .json();
    let r = c
        .post(
            &transfer(&standup),
            &json!({ "calendarId": home, "mode": "move", "revision": editor["revision"] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let moved = r.json();
    assert_eq!(moved["outcome"], "moved", "{moved}");
    assert_eq!(moved["way"], "server_move");
    assert!(moved["transfer"].is_null(), "{moved}");
    let deleted = c.get(&format!("{CALENDARS}/deleted")).await.json();
    assert_eq!(deleted["items"], json!([]), "{deleted}");
    let open = c.get(&format!("{CALENDARS}/transfers")).await.json();
    assert_eq!(open["transfers"], json!([]), "{open}");
    assert!(!f.items(&work_path).contains_key("standup.ics"));
    assert!(f.items(&home_path).contains_key("standup.ics"));
    let now = moved["eventId"].as_str().unwrap().to_owned();
    let editor = c
        .get(&format!("{CALENDARS}/events/{now}/editor"))
        .await
        .json();
    assert_eq!(
        editor["calendarId"].as_str(),
        Some(home.as_str()),
        "{editor}"
    );

    // A server that does not move: copied, checked, then removed.
    f.refuse_moves(Some(501));
    let r = c
        .post(
            &transfer(&now),
            &json!({ "calendarId": work, "mode": "move", "revision": editor["revision"] }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "moved", "{}", r.body);
    assert_eq!(r.json()["way"], "copy_then_remove", "{}", r.body);
    assert!(f.items(&work_path).contains_key("standup.ics"));
    assert!(!f.items(&home_path).contains_key("standup.ics"));
    f.refuse_moves(None);

    // Changed elsewhere since it was read: nothing moved.
    let (standup, _) = event_of(&mut c, "Standup").await;
    let writes = f.writes().len();
    let r = c
        .post(
            &transfer(&standup),
            &json!({ "calendarId": home, "mode": "move", "revision": "\"old\"" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "changed", "{}", r.body);
    assert!(r.json()["current"]["revision"].is_string(), "{}", r.body);

    // Refused: the same calendar, a read-only calendar either side, no
    // revision for a move, an unknown mode.
    let editor = c
        .get(&format!("{CALENDARS}/events/{standup}/editor"))
        .await
        .json();
    let rev = editor["revision"].clone();
    for (body, field) in [
        (
            json!({ "calendarId": work, "mode": "move", "revision": rev }),
            "calendarId",
        ),
        (json!({ "calendarId": home, "mode": "move" }), "revision"),
        (json!({ "calendarId": home, "mode": "teleport" }), "mode"),
    ] {
        let r = c.post(&transfer(&standup), &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert!(
            r.field_errors().iter().any(|f| f == field),
            "{body}: {}",
            r.body
        );
    }
    let r = c
        .post(
            &transfer(&standup),
            &json!({ "calendarId": team, "mode": "copy" }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    // Team's dentist (read-only).
    let (dentist, _) = event_of(&mut c, "Dentist").await;
    let editor = c
        .get(&format!("{CALENDARS}/events/{dentist}/editor"))
        .await
        .json();
    let r = c
        .post(
            &transfer(&dentist),
            &json!({ "calendarId": home, "mode": "move", "revision": editor["revision"] }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(f.writes().len(), writes, "nothing was written");

    // Copy To My Calendar from the read-only one: a new event of its own,
    // the original stays.
    let r = c
        .post(
            &transfer(&dentist),
            &json!({ "calendarId": home, "mode": "copy" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "copied", "{}", r.body);
    assert_eq!(r.json()["withoutPeople"], false);
    assert!(f.items(&team_path).contains_key("dentist.ics"));
    let copies = f.items(&home_path);
    assert_eq!(copies.len(), 1);
    let copy = String::from_utf8(copies.into_values().next().unwrap()).unwrap();
    assert!(!copy.contains("UID:dentist\r\n"), "{copy}");
    assert!(copy.contains("Copied by WeMailIt"), "{copy}");

    // The meeting organized by someone else: copied without people.
    let (board, _) = event_of(&mut c, "Board").await;
    let r = c
        .post(
            &transfer(&board),
            &json!({ "calendarId": home, "mode": "copy" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "copied", "{}", r.body);
    assert_eq!(r.json()["withoutPeople"], true);

    // The audit names the calendars and how, never a title.
    let entries = audit(&s).await;
    let actions: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.calendar_event_moved",
            "mail.calendar_event_moved",
            "mail.calendar_event_copied",
            "mail.calendar_event_copied",
        ],
        "{entries:?}"
    );
    assert_eq!(entries[0].1["calendar"].to_string(), work);
    assert_eq!(entries[0].1["to"].to_string(), home);
    assert_eq!(entries[0].1["way"], "server_move");
    assert_eq!(entries[1].1["way"], "copy_then_remove");
    let all = format!("{entries:?}");
    for secret in ["Standup", "Dentist", "Board"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

/// Every write done on the mail server is audited, also one not kept here
/// (storage caps) and a delete whose answer never came.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn writes_not_kept_here_and_unanswered_deletes_are_audited() {
    let (f, work_path, _) = service(ADA, ADA_PASSWORD).await;
    // Room here for the service's three events only.
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&f),
        |mut o| {
            o.limits.max_dav_items_per_owner = 3;
            o
        },
        |b| b,
    )
    .await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let work = calendar_id(&list, "Work");

    // Saved on the mail server, not kept here.
    let r = c
        .post(
            &format!("{CALENDARS}/{work}/events"),
            &json!({ "fields": new_fields("Planning") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(r.json()["kept"], false, "{}", r.body);
    assert_eq!(f.items(&work_path).len(), 3);

    // A delete whose answer never came: `unavailable`, the copy kept.
    let (standup, _) = event_of(&mut c, "Standup").await;
    let editor = c
        .get(&format!("{CALENDARS}/events/{standup}/editor"))
        .await
        .json();
    let standup_path = format!("{work_path}standup.ics");
    f.fail_writes_to(&standup_path);
    let r = c
        .post(
            &format!("{CALENDARS}/events/{standup}/delete"),
            &json!({ "revision": editor["revision"], "series": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "unavailable", "{}", r.body);
    assert!(r.json()["deletedId"].is_string(), "{}", r.body);
    f.answer_writes();
    assert!(f.items(&work_path).contains_key("standup.ics"));

    // Deleted now; then put back while nothing more fits here.
    let r = c
        .post(
            &format!("{CALENDARS}/events/{standup}/delete"),
            &json!({ "revision": editor["revision"], "series": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "deleted", "{}", r.body);
    let copy = r.json()["deletedId"].as_str().unwrap().to_owned();
    let r = c
        .post(
            &format!("{CALENDARS}/{work}/events"),
            &json!({ "fields": new_fields("Review") }),
        )
        .await;
    assert_eq!(r.json()["kept"], true, "{}", r.body);
    let r = c
        .post(
            &format!("{CALENDARS}/deleted/restore"),
            &json!({ "ids": [copy] }),
        )
        .await;
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);
    assert!(r.json()["results"][0]["eventId"].is_null(), "{}", r.body);
    assert!(f.items(&work_path).contains_key("standup.ics"));

    let entries = audit(&s).await;
    let actions: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.calendar_event_created",
            "mail.calendar_event_deleted",
            "mail.calendar_event_deleted",
            "mail.calendar_event_created",
            "mail.calendar_event_created",
        ],
        "{entries:?}"
    );
    assert_eq!(entries[0].1["kept"], false);
    assert_eq!(entries[0].1["calendar"].to_string(), work);
    assert_eq!(entries[1].1["outcome"], "unavailable");
    assert_eq!(entries[1].1["copy"], true);
    assert_eq!(entries[2].1["outcome"], "deleted");
    assert_eq!(entries[3].1["kept"], true);
    assert_eq!(entries[4].1["restored"], true);
}

/// "This One And All After It" through the route (review L8): the checks
/// in their order, a split, one that stops half way (listed, one open per
/// series, finished), and what is audited.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_series_is_split_through_the_route() {
    let (f, work_path, _) = service(ADA, ADA_PASSWORD).await;
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    synced(&mut c, &account).await;
    let split = |e: &str| format!("{CALENDARS}/events/{e}/split");
    let (standup, first) = event_of(&mut c, "Standup").await;
    let editor = c
        .get(&format!("{CALENDARS}/events/{standup}/editor"))
        .await
        .json();
    // From Monday 9 November on, at 10:00.
    let day = first + 7 * 86_400;
    let mut later = editor["fields"].clone();
    later["startDate"] = json!("2026-11-09");
    later["endDate"] = json!("2026-11-09");
    later["startTime"] = json!("10:00");
    later["endTime"] = json!("10:15");
    let body = |fields: &Value| {
        json!({ "occurrence": day, "revision": editor["revision"],
                "base": editor["fields"], "fields": fields })
    };
    let writes = f.writes().len();

    // An unknown or foreign event first: 404, before the body is read.
    let r = c
        .post(&split("999999999"), &json!({ "nonsense": true }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Unknown fields: 400.
    let mut extra = body(&later);
    extra["copy"] = json!(true);
    let r = c.post(&split(&standup), &extra).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // No revision, and fields that do not hold: 422 naming them.
    let mut no_revision = body(&later);
    no_revision["revision"] = json!("");
    let r = c.post(&split(&standup), &no_revision).await;
    assert_eq!(r.code(), "validation_failed", "{}", r.body);
    let mut backwards = later.clone();
    backwards["endTime"] = json!("09:00");
    let r = c.post(&split(&standup), &body(&backwards)).await;
    assert_eq!(r.code(), "validation_failed", "{}", r.body);
    // A meeting is never split.
    let (board, board_at) = event_of(&mut c, "Board").await;
    let board_editor = c
        .get(&format!("{CALENDARS}/events/{board}/editor"))
        .await
        .json();
    assert_eq!(board_editor["notEditable"], "meeting", "{board_editor}");
    // Its editor gives no fields, so any well-formed ones are sent.
    let r = c
        .post(
            &split(&board),
            &json!({ "occurrence": board_at, "revision": board_editor["revision"],
                     "base": editor["fields"], "fields": later }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(f.writes().len(), writes, "nothing written so far");

    // Stopped half way: the original's end got no answer.
    let standup_path = format!("{work_path}standup.ics");
    f.fail_writes_to(&standup_path);
    let r = c.post(&split(&standup), &body(&later)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "half_done", "{}", r.body);
    let half = r.json()["transfer"].clone();
    assert_eq!(half["why"], "removal_unanswered", "{half}");
    assert!(half["splitAt"].is_number(), "{half}");
    assert!(half["deletedId"].is_string(), "{half}");
    f.answer_writes();
    let open = c.get(&format!("{CALENDARS}/transfers")).await.json();
    assert_eq!(open["transfers"].as_array().unwrap().len(), 1, "{open}");
    // One open split per series: a second one is refused, nothing sent.
    let writes = f.writes().len();
    let r = c.post(&split(&standup), &body(&later)).await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(f.writes().len(), writes);
    // Finish The Split: the original ends before the day.
    let id = half["id"].as_str().unwrap();
    let r = c
        .post(
            &format!("{CALENDARS}/transfers/{id}"),
            &json!({ "choice": "remove_original" }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "moved", "{}", r.body);
    let stored = String::from_utf8(f.items(&work_path)["standup.ics"].clone()).unwrap();
    assert!(stored.contains("UNTIL="), "{stored}");
    assert_eq!(f.items(&work_path).len(), 3);

    let entries = audit(&s).await;
    let split_entries: Vec<&Value> = entries
        .iter()
        .filter(|(a, d)| a == "mail.calendar_event_changed" && d["scope"] == "split")
        .map(|(_, d)| d)
        .collect();
    assert!(
        split_entries
            .iter()
            .any(|d| d["outcome"] == "removal_unanswered" && d["copy"] == true),
        "{entries:?}"
    );
    assert!(
        split_entries
            .iter()
            .any(|d| d["choice"] == "remove_original"),
        "{entries:?}"
    );
    // Never the title.
    assert!(!format!("{entries:?}").contains("Standup"));
}

#[tokio::test]
async fn settings_and_reminders() {
    let (f, work, team) = service(ADA, ADA_PASSWORD).await;
    // The same appointment in Work: Team's "Dentist" is in a read-only
    // (shared) calendar, which does not remind.
    // Tomorrow at the next whole hour (the poll leaves out what has ended).
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let start = (now / 3600 + 25) * 3600;

    let at = |uid: &str, summary: &str| {
        String::from_utf8(DENTIST.to_vec())
            .unwrap()
            .replace(
                "DTSTART:20261127T080000Z",
                &format!("DTSTART:{}", utc(start)),
            )
            .replace(
                "DTEND:20261127T090000Z",
                &format!("DTEND:{}", utc(start + 3600)),
            )
            .replace("UID:dentist", &format!("UID:{uid}"))
            .replace("Dentist", summary)
    };
    f.put_event(&work, "checkup.ics", at("checkup", "Checkup").as_bytes());
    f.put_event(&team, "later.ics", at("later", "Dentist").as_bytes());
    let (_fakes, s) = mailfake::start_with_contacts(&f).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    synced(&mut c, &account).await;

    let settings = c.get("/api/v1/mail/calendar-settings").await.json();
    assert_eq!(settings["workStart"], "08:00");
    assert_eq!(settings["systemNotifications"], false);
    let mut changed = settings.clone();
    changed["weekStart"] = json!("sunday");
    changed["timeZone"] = json!("America/New_York");
    let r = c.put("/api/v1/mail/calendar-settings", &changed).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        c.get("/api/v1/mail/calendar-settings").await.json(),
        changed
    );
    let mut bad = changed.clone();
    bad["workEnd"] = json!("07:00");
    let r = c.put("/api/v1/mail/calendar-settings", &bad).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut unknown = changed.clone();
    unknown["extra"] = json!(1);
    let r = c.put("/api/v1/mail/calendar-settings", &unknown).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The checkup reminds 15 minutes before; the dentist at the same time
    // (read-only calendar) does not.
    let due = start - 15 * 60;
    let path = format!(
        "{CALENDARS}/reminders?from={}&to={}&timeZone=UTC",
        due - 60,
        due + 60
    );
    let list = c.get(&path).await.json();
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list["items"][0]["summary"], "Checkup", "{list}");
    assert_eq!(list["items"][0]["calendarName"], "Work", "{list}");
    assert_eq!(list["items"][0]["alarmAt"], due);
    let item = list["items"][0].clone();
    let r = c
        .post(
            &format!("{CALENDARS}/reminders/state"),
            &json!({ "eventId": item["eventId"], "occurrence": item["occurrence"], "action": "dismiss" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(c.get(&path).await.json()["items"], json!([]));
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn nothing_of_one_persons_events_reaches_another() {
    let (fake, _, _) = service(BEA, BEA_PASSWORD).await;
    let (_fakes, server) = mailfake::start_with_contacts(&fake).await;
    let (mut bea, b_account) = mailbox_user(&server, BEA, BEA_PASSWORD).await;
    let b_list = synced(&mut bea, &b_account).await;
    let b_work = calendar_id(&b_list, "Work");
    let (b_event, b_occ) = event_of(&mut bea, "Standup").await;
    let editor = bea
        .get(&format!("{CALENDARS}/events/{b_event}/editor"))
        .await
        .json();
    // A copy of Bea's under Recently Deleted.
    let r = bea
        .post(
            &format!("{CALENDARS}/{b_work}/events"),
            &json!({ "fields": new_fields("Private") }),
        )
        .await;
    let private = r.json()["eventId"].as_str().unwrap().to_owned();
    let rev = r.json()["current"]["revision"].clone();
    let r = bea
        .post(
            &format!("{CALENDARS}/events/{private}/delete"),
            &json!({ "revision": rev, "series": true }),
        )
        .await;
    let b_copy = r.json()["deletedId"].as_str().unwrap().to_owned();

    // Ada gets calendars of her own: the same service, now signing her in.
    fake.set_user(ADA, ADA_PASSWORD);
    let (mut ada, a_account) = mailbox_user(&server, ADA, ADA_PASSWORD).await;
    let a_list = synced(&mut ada, &a_account).await;
    let a_work = calendar_id(&a_list, "Work");
    assert_ne!(a_work, b_work);
    let writes = fake.writes().len();

    let fields = editor["fields"].clone();
    let missing = "987654321";
    // Ids in the path: the same 404 as a missing or malformed one, whatever
    // the body (also no body, or not JSON).
    let cases: Vec<(Method, String, Option<Value>)> = vec![
        (Method::GET, "/events/{e}/editor".into(), None),
        (
            Method::GET,
            format!("/events/{{e}}/editor?occurrence={b_occ}"),
            None,
        ),
        (
            Method::PUT,
            "/events/{e}".into(),
            Some(json!({ "revision": editor["revision"], "base": fields, "fields": fields })),
        ),
        (
            Method::POST,
            "/events/{e}/delete".into(),
            Some(json!({ "revision": editor["revision"], "series": true })),
        ),
        (Method::POST, "/events/{e}/delete".into(), Some(json!([]))),
        (
            Method::POST,
            "/events/{e}/transfer".into(),
            Some(json!({ "calendarId": a_work, "mode": "copy" })),
        ),
        (
            Method::POST,
            "/events/{e}/transfer".into(),
            Some(json!({ "calendarId": a_work, "mode": "move", "revision": editor["revision"] })),
        ),
        (
            Method::POST,
            "/{c}/events".into(),
            Some(json!({ "fields": new_fields("Eve") })),
        ),
        (Method::POST, "/{c}/events".into(), None),
    ];
    for (method, path, body) in &cases {
        let fill = |id: &str| format!("{CALENDARS}{}", path.replace("{e}", id).replace("{c}", id));
        let foreign_id = if path.contains("{c}") {
            &b_work
        } else {
            &b_event
        };
        let foreign = ada
            .send(method.clone(), &fill(foreign_id), body.as_ref(), &[])
            .await;
        let absent = ada
            .send(method.clone(), &fill(missing), body.as_ref(), &[])
            .await;
        let bad = ada
            .send(method.clone(), &fill("abc"), body.as_ref(), &[])
            .await;
        assert_eq!(
            (foreign.status, foreign.code().as_str()),
            (StatusCode::NOT_FOUND, "not_found"),
            "{method} {path}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{method} {path}");
        assert_eq!(foreign.body, bad.body, "{method} {path}");
    }
    // Ids in a body: the same.
    for (path, body) in [
        (
            format!("{CALENDARS}/deleted/restore"),
            Box::new(|id: &str| json!({ "ids": [id] })) as Box<dyn Fn(&str) -> Value>,
        ),
        (
            format!("{CALENDARS}/reminders/state"),
            Box::new(|id: &str| json!({ "eventId": id, "occurrence": b_occ, "action": "dismiss" })),
        ),
    ] {
        let foreign_id = if path.ends_with("restore") {
            &b_copy
        } else {
            &b_event
        };
        let foreign = ada.post(&path, &body(foreign_id)).await;
        let absent = ada.post(&path, &body(missing)).await;
        let bad = ada.post(&path, &body("abc")).await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{path}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path}");
        assert_eq!(foreign.body, bad.body, "{path}");
    }
    // A calendar in a transfer's body: Ada's event to Bea's calendar is the
    // same 404 as a missing or malformed calendar id.
    let (a_event, _) = event_of(&mut ada, "Standup").await;
    let path = format!("{CALENDARS}/events/{a_event}/transfer");
    let to = |id: &str| json!({ "calendarId": id, "mode": "copy" });
    let foreign = ada.post(&path, &to(&b_work)).await;
    let absent = ada.post(&path, &to(missing)).await;
    let bad = ada.post(&path, &to("abc")).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, bad.body);
    // Ada's lists show nothing of Bea's.
    assert_eq!(
        ada.get(&format!("{CALENDARS}/deleted")).await.json()["items"],
        json!([])
    );
    assert_eq!(fake.writes().len(), writes, "nothing was written for Ada");
    // Bea's copy is still there.
    assert_eq!(
        bea.get(&format!("{CALENDARS}/deleted")).await.json()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn changes_need_the_csrf_token_and_are_rate_limited() {
    let (f, _, _) = service(ADA, ADA_PASSWORD).await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_calendar_write.max = 2;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&f),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let list = synced(&mut c, &account).await;
    let work = calendar_id(&list, "Work");
    let (event, _) = event_of(&mut c, "Standup").await;

    let token = c.csrf.take();
    for (method, path) in [
        (Method::POST, format!("{CALENDARS}/{work}/events")),
        (Method::PUT, format!("{CALENDARS}/events/{event}")),
        (Method::POST, format!("{CALENDARS}/events/{event}/delete")),
        (Method::POST, format!("{CALENDARS}/events/{event}/transfer")),
        (Method::POST, format!("{CALENDARS}/deleted/restore")),
        (Method::PUT, "/api/v1/mail/calendar-settings".to_owned()),
        (Method::POST, format!("{CALENDARS}/reminders/state")),
    ] {
        let r = c.send(method.clone(), &path, Some(&json!({})), &[]).await;
        assert_eq!(
            r.status,
            StatusCode::FORBIDDEN,
            "{method} {path}: {}",
            r.body
        );
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;

    // Every change counts, also one for an id that does not exist: the
    // limit is checked first.
    for _ in 0..2 {
        let r = c
            .post(
                &format!("{CALENDARS}/987654321/events"),
                &json!({ "fields": new_fields("x") }),
            )
            .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }
    let r = c
        .post(
            &format!("{CALENDARS}/{work}/events"),
            &json!({ "fields": new_fields("x") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    // Reading is not a change.
    assert_eq!(c.get(CALENDARS).await.status, StatusCode::OK);
}
