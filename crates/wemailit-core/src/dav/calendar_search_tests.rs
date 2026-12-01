//! Searching events against the DAV fake (`calendar::search`): the stored
//! copy of the shown calendars, two years either way; a series once, at its
//! next occurrence (days left out and changed on their own respected);
//! changed occurrences by their own text; declined meetings only when asked
//! for; hidden calendars never.
//!
//! The times are relative to the clock: the search tells upcoming from past
//! by the time it runs.

#![allow(clippy::needless_pass_by_value)] // tests: plain fixtures

use super::*;
use crate::calendar::search::{EventSearch, SearchField, SearchResults};

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

/// `t` as an iCalendar UTC time.
fn utc(t: i64) -> String {
    jiff::Timestamp::from_second(t)
        .unwrap()
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string()
}

fn ics(body: &str) -> Vec<u8> {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\n{body}END:VCALENDAR\r\n").into_bytes()
}

fn single(uid: &str, summary: &str, start: i64, extra: &str) -> Vec<u8> {
    ics(&format!(
        "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:{summary}\r\n\
         DTSTART:{}\r\nDTEND:{}\r\n{extra}END:VEVENT\r\n",
        utc(start),
        utc(start + HOUR)
    ))
}

fn search(text: &str, show_declined: bool) -> EventSearch {
    EventSearch {
        text: text.to_owned(),
        time_zone: "UTC".to_owned(),
        show_declined,
    }
}

fn titles(r: &SearchResults) -> Vec<(&str, i64, bool)> {
    r.hits
        .iter()
        .map(|h| {
            (
                h.occurrence.summary.as_str(),
                h.occurrence.start,
                h.upcoming,
            )
        })
        .collect()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_search_finds_each_event_once_at_its_next_time() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    env.dav.with(|s| {
        for c in &mut s.collections {
            if c.path == team {
                // Shared read only: starts hidden, never downloaded.
                c.read_only = true;
            }
        }
    });
    // The whole hour now, so every time below is a whole hour.
    let now = unix_now();
    let h = now - now.rem_euclid(HOUR);
    // A weekly series whose 11th day is 2 hours from now: that day is left
    // out, the 12th was changed on its own (another title, an hour later),
    // so the series' next time is its 13th day.
    let s0 = h + 2 * HOUR - 70 * DAY;
    let series = ics(&format!(
        "BEGIN:VEVENT\r\nUID:design\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Design Review\r\n\
         DTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY\r\nEXDATE:{}\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:design\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID:{}\r\n\
         SUMMARY:Design Sync\r\nDTSTART:{}\r\nDTEND:{}\r\nEND:VEVENT\r\n",
        utc(s0),
        utc(s0 + HOUR),
        utc(s0 + 70 * DAY),
        utc(s0 + 77 * DAY),
        utc(s0 + 77 * DAY + HOUR),
        utc(s0 + 77 * DAY + 2 * HOUR),
    ));
    env.dav.put_item(&work, "design.ics", &series);
    // A weekly series that ended 20 days ago: its latest day.
    let o0 = h - 100 * DAY;
    let old = ics(&format!(
        "BEGIN:VEVENT\r\nUID:old\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Old Series Review\r\n\
         DTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY;UNTIL={}\r\nEND:VEVENT\r\n",
        utc(o0),
        utc(o0 + HOUR),
        utc(h - 20 * DAY),
    ));
    env.dav.put_item(&work, "old.ics", &old);
    for (name, body) in [
        (
            "budget.ics",
            single(
                "budget",
                "Budget Review With Finance",
                h + 10 * DAY,
                "LOCATION:Room 3\r\n",
            ),
        ),
        (
            "car.ics",
            single(
                "car",
                "Car Service",
                h + 30 * DAY,
                "DESCRIPTION:Bring it in for the annual review of tyres.\r\n",
            ),
        ),
        (
            "quarterly.ics",
            single("quarterly", "Quarterly Review", h - 60 * DAY, ""),
        ),
        // Beyond two years back: not searched.
        (
            "ancient.ics",
            single("ancient", "Ancient Review", h - 800 * DAY, ""),
        ),
        (
            "retro.ics",
            single(
                "retro",
                "Retro Review",
                h + 5 * DAY,
                &format!(
                    "ORGANIZER;CN=Mira Holt:mailto:mira@example.com\r\n\
                     ATTENDEE;PARTSTAT=DECLINED:mailto:{USER}\r\n"
                ),
            ),
        ),
        (
            "lunch.ics",
            single(
                "lunch",
                "Lunch",
                h + 3 * DAY,
                &format!(
                    "ORGANIZER;CN=Mira Holt:mailto:mira@example.com\r\n\
                     ATTENDEE;PARTSTAT=ACCEPTED:mailto:{USER}\r\n"
                ),
            ),
        ),
    ] {
        env.dav.put_item(&work, name, &body);
    }
    env.dav.put_item(
        &team,
        "team.ics",
        &single("team", "Team Review", h + DAY, ""),
    );
    sync_calendars_now(&env).await;

    let found = env
        .handle
        .search_calendar_events(search("review", false))
        .await
        .unwrap();
    assert_eq!(
        titles(&found),
        [
            ("Budget Review With Finance", h + 10 * DAY, true),
            ("Design Review", s0 + 84 * DAY, true),
            ("Car Service", h + 30 * DAY, true),
            ("Old Series Review", o0 + 77 * DAY, false),
            ("Quarterly Review", h - 60 * DAY, false),
        ],
        "{found:?}"
    );
    assert!(!found.truncated);
    assert!(found.from <= h - 730 * DAY && found.to >= h + 730 * DAY);
    let design = &found.hits[1];
    assert!(design.occurrence.repeats && !design.occurrence.changed);
    assert_eq!(design.matched, [SearchField::Title]);
    assert_eq!(design.excerpt, None);
    let car = &found.hits[2];
    assert_eq!(car.matched, [SearchField::Notes]);
    assert_eq!(
        car.excerpt.as_deref(),
        Some("…it in for the annual review of tyres.")
    );
    // The key opens the occurrence as a range has it.
    let range = env
        .handle
        .calendar_events(crate::calendar::EventQuery {
            from: design.occurrence.start - DAY,
            to: design.occurrence.start + DAY,
            time_zone: "UTC".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    assert!(range
        .occurrences
        .iter()
        .any(|o| o.key == design.occurrence.key));

    // The changed day, by its own title, at its own time.
    let sync = env
        .handle
        .search_calendar_events(search("design sync", false))
        .await
        .unwrap();
    assert_eq!(titles(&sync), [("Design Sync", s0 + 77 * DAY + HOUR, true)]);
    assert!(sync.hits[0].occurrence.changed);

    // Declined meetings only when asked for; people by name and address.
    let with_declined = env
        .handle
        .search_calendar_events(search("review", true))
        .await
        .unwrap();
    assert_eq!(with_declined.hits[0].occurrence.summary, "Retro Review");
    assert!(with_declined.hits[0].occurrence.declined);
    assert_eq!(with_declined.hits.len(), 6);
    let mira = env
        .handle
        .search_calendar_events(search("Mira", false))
        .await
        .unwrap();
    assert_eq!(titles(&mira), [("Lunch", h + 3 * DAY, true)]);
    assert_eq!(mira.hits[0].matched, [SearchField::People]);
    assert_eq!(
        mira.hits[0].excerpt.as_deref(),
        Some("Mira Holt <mira@example.com>")
    );
    let by_address = env
        .handle
        .search_calendar_events(search("mira@example.com", false))
        .await
        .unwrap();
    assert_eq!(by_address.hits.len(), 1);

    // Showing the hidden calendar (and syncing) makes its events found.
    let list = env.handle.calendars().await.unwrap();
    let team_id = list.accounts[0]
        .calendars
        .iter()
        .find(|c| c.name == "Team")
        .unwrap()
        .id;
    env.handle.set_calendar_shown(team_id, true).await.unwrap();
    sync_calendars_now(&env).await;
    let found = env
        .handle
        .search_calendar_events(search("team review", false))
        .await
        .unwrap();
    assert_eq!(titles(&found), [("Team Review", h + DAY, true)]);
    assert!(found.hits[0].occurrence.read_only);

    // Nothing was written to the server: only reads.
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| matches!(l.method.as_str(), "PROPFIND" | "REPORT" | "GET")));
}

#[tokio::test]
async fn a_search_is_bounded_and_text_that_cannot_match_finds_nothing() {
    use crate::calendar::search::{MAX_SEARCH_CHARS, MAX_SEARCH_WORDS};
    let env = env(DavState::default()).await;
    for bad in [
        search(&"a".repeat(MAX_SEARCH_CHARS + 1), false),
        search(&"a ".repeat(MAX_SEARCH_WORDS + 1), false),
        EventSearch {
            time_zone: "Mars/Olympus".into(),
            ..search("review", false)
        },
    ] {
        let err = env.handle.search_calendar_events(bad).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
    let none = env
        .handle
        .search_calendar_events(search("--- ***", false))
        .await
        .unwrap();
    assert!(none.hits.is_empty() && !none.truncated);
}

fn unix_now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}
