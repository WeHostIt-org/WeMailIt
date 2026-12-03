//! Calendars, round one (`/api/v1/mail/calendars`, `/mail/calendars/...` and
//! the calendar sync of an account), against the engine's fake IMAP and SMTP
//! servers and its fake DAV server (`SOGo`-shaped, CalDAV and CardDAV), all on
//! 127.0.0.1 (nothing reaches the internet). The connect policy is the
//! production one (DAV only on the account's own mail host).

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::background::{Attempt, BackgroundHost};
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};
use wemailit_server::background::{Key, ServerHost, ACTIVE_WINDOW_SECONDS};

const CALENDARS: &str = "/api/v1/mail/calendars";
/// The week of 6 January 2025 (UTC).
const WEEK: &str = "/api/v1/mail/calendars/events?from=1736121600&to=1736726400&timeZone=UTC";

fn ics(events: &[&[&str]]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
    for lines in events {
        out.push_str("BEGIN:VEVENT\r\n");
        for l in *lines {
            out.push_str(l);
            out.push_str("\r\n");
        }
        out.push_str("END:VEVENT\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out.into_bytes()
}

/// Ada's calendar service: "Work" (a daily stand-up with one moved
/// occurrence, a board meeting with hostile text) and a shared read-only
/// "Team" (an all-day event).
async fn ada_calendars() -> FakeContacts {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let work = f.add_calendar("work", "Work", Some("#3366CC"));
    f.put_event(
        &work,
        "standup.ics",
        &ics(&[
            &[
                "UID:standup",
                "DTSTART;TZID=Europe/Berlin:20250106T100000",
                "DTEND;TZID=Europe/Berlin:20250106T101500",
                "RRULE:FREQ=DAILY;COUNT=5",
                "SUMMARY:Stand-up",
            ],
            &[
                "UID:standup",
                "RECURRENCE-ID;TZID=Europe/Berlin:20250108T100000",
                "DTSTART;TZID=Europe/Berlin:20250108T150000",
                "DTEND;TZID=Europe/Berlin:20250108T151500",
                "SUMMARY:Stand-up (moved)",
            ],
        ]),
    );
    f.put_event(
        &work,
        "board.ics",
        &ics(&[&[
            "UID:board",
            "DTSTART:20250109T130000Z",
            "DTEND:20250109T140000Z",
            "SUMMARY:<img src=x onerror=alert(1)> Board \u{202E}evil",
            "LOCATION:https://meet.example/board",
            "DESCRIPTION:<b>Agenda</b>\\n<script>alert(1)</script>",
            "ORGANIZER;CN=Mira:mailto:mira@example.com",
            &format!("ATTENDEE;CN=Ada;PARTSTAT=ACCEPTED:mailto:{ADA}"),
            "ATTENDEE;CN=Tracker:https://track.example/pixel.png",
        ]]),
    );
    let team = f.add_calendar("team", "Team", None);
    f.set_read_only(&team);
    f.put_event(
        &team,
        "day.ics",
        &ics(&[&["UID:day", "DTSTART;VALUE=DATE:20250107", "SUMMARY:Team Day"]]),
    );
    f
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = r.json();
    let id = accounts[0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("an account: {accounts}"))
        .to_owned();
    (c, id)
}

fn sync_path(account: &str) -> String {
    format!("/api/v1/mail/accounts/{account}/calendars/sync")
}

/// Starts a calendar sync and waits for it to end; returns its last state.
async fn sync(c: &mut Client<'_>, account: &str) -> Value {
    let r = c.send(Method::POST, &sync_path(account), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..200 {
        let state = c.get(&sync_path(account)).await.json();
        if state["state"] == "finished" {
            return state;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the calendar sync did not end");
}

fn shown_path(calendar: &str) -> String {
    format!("/api/v1/mail/calendars/{calendar}/shown")
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn calendars_are_found_synced_shown_and_read() {
    let calendars = ada_calendars().await;
    let (_fakes, s) = mailfake::start_with_contacts(&calendars).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    // First use: nothing asked, nothing looked for.
    let list = c.get(CALENDARS).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    let list = list.json();
    assert_eq!(list["found"], false);
    assert_eq!(list["accounts"][0]["calendars"], json!([]));
    assert_eq!(list["accounts"][0]["sync"]["state"], "idle");
    assert_eq!(
        calendars.requests(),
        0,
        "nothing asked before Find Calendars"
    );
    let empty = c.get(WEEK).await;
    assert_eq!(empty.status, StatusCode::OK);
    assert_eq!(empty.json()["occurrences"], json!([]));

    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "synced", "{state}");
    assert_eq!(state["complete"], true);
    assert_eq!(
        state["events"], 2,
        "the hidden shared calendar is not downloaded"
    );
    assert_eq!(state["failedCalendars"], json!([]));
    assert!(state["lastSyncedAt"].is_i64());

    let list = c.get(CALENDARS).await.json();
    assert_eq!(list["found"], true);
    let cals = list["accounts"][0]["calendars"].as_array().unwrap();
    assert_eq!(cals.len(), 2, "{list}");
    assert_eq!(cals[0]["name"], "Work");
    assert_eq!(cals[0]["serverColor"], "#3366cc");
    assert_eq!(cals[0]["shown"], true);
    assert_eq!(cals[0]["readOnly"], false);
    assert_eq!(cals[0]["events"], 2);
    assert_eq!(cals[1]["name"], "Team");
    assert_eq!(cals[1]["readOnly"], true);
    assert_eq!(cals[1]["shown"], false, "shared calendars start hidden");
    let team = cals[1]["id"].as_str().unwrap().to_owned();

    // The week: the series in Berlin time, the moved one, the board meeting.
    let week = c.get(WEEK).await;
    assert_eq!(week.status, StatusCode::OK, "{}", week.body);
    let week = week.json();
    assert_eq!(week["timeZone"], "UTC");
    assert_eq!(week["truncated"], false);
    let occ = week["occurrences"].as_array().unwrap();
    let starts: Vec<i64> = occ.iter().map(|o| o["start"].as_i64().unwrap()).collect();
    assert_eq!(
        starts,
        [
            1_736_154_000, // 6 Jan 09:00 UTC = 10:00 Berlin
            1_736_240_400,
            1_736_344_800, // moved to 15:00 Berlin
            1_736_413_200,
            1_736_427_600, // the board meeting, 13:00 UTC
            1_736_499_600,
        ],
        "{week}"
    );
    let moved = &occ[2];
    assert_eq!(moved["changed"], true);
    assert_eq!(moved["repeats"], true);
    assert_eq!(moved["timeZone"], "Europe/Berlin");
    let board = &occ[4];
    // Text is passed on as text, with hidden and bidi characters removed.
    let summary = board["summary"].as_str().unwrap();
    assert!(
        summary.contains("<img src=x onerror=alert(1)>"),
        "{summary}"
    );
    assert!(!summary.contains('\u{202E}'));
    let board_id = board["eventId"].as_str().unwrap().to_owned();

    // One event's details.
    let r = c
        .get(&format!("/api/v1/mail/calendars/events/{board_id}"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let event = r.json();
    assert_eq!(event["calendarName"], "Work");
    assert_eq!(event["location"], "https://meet.example/board");
    assert!(event["description"]
        .as_str()
        .unwrap()
        .contains("<script>alert(1)</script>"));
    assert_eq!(event["organizer"]["address"], "mira@example.com");
    assert_eq!(event["attendees"][0]["you"], true);
    assert_eq!(event["attendees"][0]["status"], "accepted");
    assert!(
        event["attendees"][1]["address"].is_null(),
        "only plain addresses"
    );
    // Nothing named in an event was fetched: the DAV service saw only
    // discovery and sync, and nothing else was contacted.
    let asked = calendars.requests();
    c.get(&format!("/api/v1/mail/calendars/events/{board_id}"))
        .await;
    assert_eq!(calendars.requests(), asked);

    // Show the shared calendar: it was not downloaded while hidden, so a
    // sync starts by itself; then its all-day event comes first.
    let r = c.post(&shown_path(&team), &json!({ "shown": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["shown"], true);
    assert_eq!(r.json()["events"], 0);
    let mut ended = false;
    for _ in 0..200 {
        let state = c.get(&sync_path(&account)).await.json();
        if state["state"] == "finished" && state["running"] == false && state["events"] == 3 {
            ended = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(ended, "showing a hidden calendar synced it");
    assert!(calendars.requests() > asked);
    assert!(calendars.only_reads(), "show/hide itself is never sent");
    let week = c.get(WEEK).await.json();
    let first = &week["occurrences"][0];
    assert_eq!(first["summary"], "Team Day");
    assert_eq!(first["allDay"], true);
    assert_eq!(first["startDate"], "2025-01-07");
    assert_eq!(first["endDate"], "2025-01-08");
    assert_eq!(first["readOnly"], true);
    let team_day = first["eventId"].as_str().unwrap().to_owned();
    // ... and kept across syncs; hidden again.
    sync(&mut c, &account).await;
    let list = c.get(CALENDARS).await.json();
    assert_eq!(list["accounts"][0]["calendars"][1]["shown"], true);
    let r = c.post(&shown_path(&team), &json!({ "shown": false })).await;
    assert_eq!(r.json()["shown"], false);
    assert_eq!(r.json()["events"], 0, "hiding drops its events");
    let r = c
        .get(&format!("/api/v1/mail/calendars/events/{team_day}"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(
        c.get(WEEK).await.json()["occurrences"]
            .as_array()
            .unwrap()
            .len(),
        6
    );

    // A floating or all-day event follows the zone asked for.
    let berlin = c
        .get("/api/v1/mail/calendars/events?from=1736121600&to=1736726400&timeZone=Europe%2FBerlin")
        .await;
    assert_eq!(berlin.status, StatusCode::OK, "{}", berlin.body);
    assert_eq!(berlin.json()["timeZone"], "Europe/Berlin");
}

#[tokio::test]
async fn the_sync_states_are_reported() {
    // None found.
    let none = FakeContacts::start(ADA, ADA_PASSWORD).await;
    none.hide_service();
    let (_fakes, s) = mailfake::start_with_contacts(&none).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "none_found", "{state}");
    for t in state["tried"].as_array().unwrap() {
        let url = t["url"].as_str().unwrap();
        assert!(url.starts_with("https://127.0.0.1"), "{url}");
        assert!(url.contains("caldav") || url.contains("SOGo"), "{url}");
    }
    // Asking is remembered even when nothing was found.
    assert_eq!(c.get(CALENDARS).await.json()["found"], true);

    // Sign-in refused: mail still opens.
    let refused = FakeContacts::start(ADA, "another password").await;
    let (_fakes, s) = mailfake::start_with_contacts(&refused).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "sign_in_refused", "{state}");
    assert!(!state.to_string().contains(ADA_PASSWORD));
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Unreachable: nothing listens on the DAV port.
    let (_fakes, s) = mailfake::start_sending().await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "unavailable", "{state}");
    assert_eq!(state["reason"], "unreachable");
}

#[tokio::test]
async fn nothing_of_one_persons_calendars_reaches_another() {
    let calendars = ada_calendars().await;
    let (_fakes, s) = mailfake::start_with_contacts(&calendars).await;
    let (mut a, a_account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, b_account) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    assert_eq!(sync(&mut a, &a_account).await["outcome"], "synced");
    let list = a.get(CALENDARS).await.json();
    let calendar = list["accounts"][0]["calendars"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let event = a.get(WEEK).await.json()["occurrences"][0]["eventId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Bea sees none of it, also after asking for her own.
    for _ in 0..2 {
        let list = b.get(CALENDARS).await.json();
        assert_eq!(list["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(list["accounts"][0]["accountId"], b_account.as_str());
        assert_eq!(list["accounts"][0]["calendars"], json!([]));
        let week = b.get(WEEK).await.json();
        assert_eq!(week["occurrences"], json!([]), "{week}");
        sync(&mut b, &b_account).await;
    }

    // Ada's ids are "not found" for Bea, exactly like ids that do not exist,
    // whatever body is sent.
    let foreign = b
        .get(&format!("/api/v1/mail/calendars/events/{event}"))
        .await;
    let absent = b.get("/api/v1/mail/calendars/events/987654321").await;
    let bad = b.get("/api/v1/mail/calendars/events/abc").await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, bad.body);
    for body in [
        json!({ "shown": false }),
        json!({ "shown": "x" }),
        json!([]),
    ] {
        let foreign = b.post(&shown_path(&calendar), &body).await;
        let absent = b.post(&shown_path("987654321"), &body).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
    }
    let r = b
        .send(
            Method::POST,
            &shown_path(&calendar),
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "ownership before the body");
    for (method, path) in [
        (Method::POST, sync_path(&a_account)),
        (Method::GET, sync_path(&a_account)),
    ] {
        let r = b.send(method, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    }

    // Ada's choice was not changed.
    let list = a.get(CALENDARS).await.json();
    assert_eq!(list["accounts"][0]["calendars"][0]["shown"], true);
}

#[tokio::test]
async fn requests_are_validated_and_need_the_csrf_token() {
    let calendars = ada_calendars().await;
    let (_fakes, s) = mailfake::start_with_contacts(&calendars).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let base = "/api/v1/mail/calendars/events";
    let day = 86_400;
    for (query, field) in [
        (String::new(), "from"),
        ("from=1&timeZone=UTC".to_owned(), "to"),
        ("from=1&to=2".to_owned(), "timeZone"),
        ("from=x&to=2&timeZone=UTC".to_owned(), "from"),
        ("from=1&to=2.5&timeZone=UTC".to_owned(), "to"),
        ("from=10&to=10&timeZone=UTC".to_owned(), "to"),
        ("from=10&to=5&timeZone=UTC".to_owned(), "to"),
        (format!("from=0&to={}&timeZone=UTC", 62 * day + 1), "to"),
        ("from=1&to=2&timeZone=Mars%2FOlympus".to_owned(), "timeZone"),
        (
            "from=1&to=2&timeZone=..%2F..%2Fetc%2Fpasswd".to_owned(),
            "timeZone",
        ),
        (
            format!("from=1&to=2&timeZone={}", "A".repeat(100)),
            "timeZone",
        ),
    ] {
        let r = c.get(&format!("{base}?{query}")).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}: {}",
            r.body
        );
        assert!(
            r.field_errors().iter().any(|f| f == field),
            "{query}: {}",
            r.body
        );
        assert!(!r.body.contains("Olympus") && !r.body.contains("passwd"));
    }
    // 62 days exactly is fine.
    let r = c
        .get(&format!("{base}?from=0&to={}&timeZone=UTC", 62 * day))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let calendar = c.get(CALENDARS).await.json()["accounts"][0]["calendars"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = shown_path(&calendar);
    for body in [
        json!({ "shown": true, "extra": 1 }),
        json!([]),
        json!({ "shown": "yes" }),
        json!({}),
    ] {
        let r = c.post(&path, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
    }
    let r = c
        .send(Method::POST, &path, None, &[("content-type", "text/plain")])
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);

    // Without the CSRF token, every calendar POST is refused.
    let token = c.csrf.take();
    for path in [path.clone(), sync_path(&account)] {
        let r = c.post(&path, &json!({ "shown": true })).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;
}

const SEARCH: &str = "/api/v1/mail/calendars/search";

#[tokio::test]
async fn events_are_searched_in_the_shown_calendars_only_for_their_owner() {
    let calendars = ada_calendars().await;
    let (_fakes, s) = mailfake::start_with_contacts(&calendars).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, b_account) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    sync(&mut c, &account).await;
    sync(&mut b, &b_account).await;
    let asked = calendars.requests();

    // The title, the people and the notes; the words in the body only.
    let r = c
        .post(SEARCH, &json!({ "q": "board", "timeZone": "UTC" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let found = r.json();
    assert_eq!(found["timeZone"], "UTC");
    let now = found["now"].as_i64().unwrap();
    assert_eq!(found["from"].as_i64().unwrap(), now - 731 * 86_400);
    assert_eq!(found["to"].as_i64().unwrap(), now + 731 * 86_400);
    assert_eq!(found["truncated"], false);
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{found}");
    assert_eq!(results[0]["upcoming"], false, "January 2025 is past");
    assert_eq!(results[0]["matched"], json!(["title", "place"]));
    let r = c
        .post(SEARCH, &json!({ "q": "mira", "timeZone": "UTC" }))
        .await
        .json();
    assert_eq!(r["results"][0]["matched"], json!(["people"]), "{r}");
    assert_eq!(r["results"][0]["excerpt"], "Mira <mira@example.com>");
    let r = c
        .post(SEARCH, &json!({ "q": "agenda", "timeZone": "UTC" }))
        .await
        .json();
    assert_eq!(r["results"][0]["matched"], json!(["notes"]), "{r}");
    // A repeating event shows once; the hidden Team calendar is not searched.
    let r = c
        .post(
            SEARCH,
            &json!({ "q": "stand-up", "timeZone": "Europe/Berlin" }),
        )
        .await
        .json();
    let standups: Vec<&Value> = r["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["occurrence"]["summary"] == "Stand-up")
        .collect();
    assert_eq!(standups.len(), 1, "{r}");
    // With how it repeats, to show in words.
    assert!(standups[0]["rule"]["frequency"].is_string(), "{r}");
    let r = c
        .post(SEARCH, &json!({ "q": "team day", "timeZone": "UTC" }))
        .await
        .json();
    assert_eq!(r["results"], json!([]), "{r}");
    assert_eq!(
        calendars.requests(),
        asked,
        "searching asks the DAV server nothing"
    );

    // Bea finds none of Ada's events.
    let r = b
        .post(SEARCH, &json!({ "q": "board", "timeZone": "UTC" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["results"], json!([]));

    search_refusals(&mut c).await;
}

/// Refused searches: no words, too many, a bad zone; a body that cannot be
/// read; no CSRF token.
async fn search_refusals(c: &mut Client<'_>) {
    for (body, field) in [
        (json!({ "timeZone": "UTC" }), "q"),
        (json!({ "q": "  ", "timeZone": "UTC" }), "q"),
        (json!({ "q": "x".repeat(201), "timeZone": "UTC" }), "q"),
        (
            json!({ "q": "a b c d e f g h i j k", "timeZone": "UTC" }),
            "q",
        ),
        (json!({ "q": "board" }), "timeZone"),
        (
            json!({ "q": "board", "timeZone": "Mars/Olympus" }),
            "timeZone",
        ),
    ] {
        let r = c.post(SEARCH, &body).await;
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
        assert!(!r.body.contains("Olympus"));
    }
    for body in [
        json!({ "q": "board", "timeZone": "UTC", "extra": 1 }),
        json!([]),
    ] {
        let r = c.post(SEARCH, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
    }
    let token = c.csrf.take();
    let r = c
        .post(SEARCH, &json!({ "q": "board", "timeZone": "UTC" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    c.csrf = token;
}

#[tokio::test]
async fn calendar_requests_are_rate_limited_per_person() {
    let calendars = ada_calendars().await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_calendar.max = 3;
    policies.mail_calendar_sync.max = 1;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&calendars),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;

    for _ in 0..3 {
        assert_eq!(a.get(CALENDARS).await.status, StatusCode::OK);
    }
    // Every request counts, also one for an id that does not exist or a
    // range that is refused: the limit is checked first.
    for path in [
        "/api/v1/mail/calendars/events/987654321",
        "/api/v1/mail/calendars/events?from=5&to=1&timeZone=UTC",
        WEEK,
    ] {
        let r = a.get(path).await;
        assert_eq!(
            r.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{path}: {}",
            r.body
        );
        assert_eq!(r.code(), "rate_limited");
    }
    let r = a
        .post(&shown_path("987654321"), &json!({ "shown": true }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);

    let path = sync_path(&account);
    assert_eq!(
        a.send(Method::POST, &path, None, &[]).await.status,
        StatusCode::OK
    );
    assert_eq!(
        a.send(Method::POST, &path, None, &[]).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // Bea has her own budget.
    assert_eq!(b.get(CALENDARS).await.status, StatusCode::OK);
}

#[tokio::test]
async fn background_sync_syncs_calendars_after_mail_once_asked_for() {
    let calendars = ada_calendars().await;
    let (_fakes, s) = mailfake::start_with_contacts(&calendars).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (host, key) = background(&s).await;
    // Never asked for: background sync does not look for calendars.
    assert_eq!(host.sync(key).await, Attempt::Synced);
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["state"], "idle", "{status}");
    assert_eq!(c.get(CALENDARS).await.json()["found"], false);

    // Asked once: from then on it runs after mail (and contacts), when due.
    sync(&mut c, &account).await;
    let synced_at = c.get(&sync_path(&account)).await.json()["lastSyncedAt"]
        .as_i64()
        .unwrap();
    // Within its interval: not asked again.
    let asked = calendars.requests();
    assert_eq!(host.sync(key).await, Attempt::Synced);
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["lastSyncedAt"], synced_at);
    // Contacts may have been synced (same service); calendars were not
    // discovered again within the interval.
    assert!(calendars.requests() >= asked);
    s.clock.advance(20 * 60);
    assert_eq!(host.sync(key).await, Attempt::Synced);
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["outcome"], "synced", "{status}");
    assert_eq!(status["running"], false);
}

/// Background sync's host for `s` and the key of its only account.
async fn background(s: &TestServer) -> (ServerHost, Key) {
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    let key = list[0].key;
    (host, key)
}
