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
async fn text_over_the_limits_is_refused_and_text_that_cannot_match_finds_nothing() {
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

/// Five upcoming "Review" events, one a day from tomorrow, synced.
async fn five_reviews() -> (Env, i64) {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let now = unix_now();
    let h = now - now.rem_euclid(HOUR);
    for i in 1..=5 {
        env.dav.put_item(
            &work,
            &format!("r{i}.ics"),
            &single(&format!("r{i}"), &format!("Review {i}"), h + i * DAY, ""),
        );
    }
    sync_calendars_now(&env).await;
    (env, h)
}

#[tokio::test]
async fn each_cap_cuts_a_search_short_and_says_so() {
    use crate::calendar::search::SearchCaps;
    let (env, h) = five_reviews().await;
    let run = |caps: SearchCaps, text: &'static str| {
        let handle = &env.handle;
        async move {
            handle
                .search_calendar_events_within(search(text, false), caps)
                .await
                .unwrap()
        }
    };
    let all: Vec<(&str, i64, bool)> = ["Review 1", "Review 2", "Review 3", "Review 4", "Review 5"]
        .into_iter()
        .zip(1i64..)
        .map(|(t, i)| (t, h + i * DAY, true))
        .collect();
    // Within the caps: all five, not cut; in batches of two the same.
    let found = run(SearchCaps::default(), "review").await;
    assert_eq!(titles(&found), all);
    assert!(!found.truncated);
    let found = run(
        SearchCaps {
            batch: 2,
            ..SearchCaps::default()
        },
        "review",
    )
    .await;
    assert_eq!(titles(&found), all, "the cursor reads every batch once");
    assert!(!found.truncated);
    // Each cap: cut, and said so, with results or without.
    for (what, caps, kept) in [
        (
            "rows",
            SearchCaps {
                rows: 2,
                batch: 1,
                ..SearchCaps::default()
            },
            2,
        ),
        (
            "bytes",
            SearchCaps {
                bytes: 1,
                ..SearchCaps::default()
            },
            0,
        ),
        (
            "matches",
            SearchCaps {
                matches: 3,
                ..SearchCaps::default()
            },
            3,
        ),
        (
            "results",
            SearchCaps {
                results: 2,
                ..SearchCaps::default()
            },
            2,
        ),
        (
            "time",
            SearchCaps {
                time: std::time::Duration::ZERO,
                ..SearchCaps::default()
            },
            0,
        ),
    ] {
        let found = run(caps.clone(), "review").await;
        assert_eq!(found.hits.len(), kept, "{what}: {found:?}");
        assert!(found.truncated, "{what}: a cut search says so");
        if what == "results" {
            assert_eq!(titles(&found), all[..kept], "the soonest ones");
        }
        // Nothing found within a cap is still a cut search, never a
        // complete "no events match".
        if what != "matches" && what != "results" {
            let none = run(caps, "zebra").await;
            assert!(none.hits.is_empty() && none.truncated, "{what}: {none:?}");
        }
    }
}

#[tokio::test]
async fn other_reads_go_on_while_a_search_waits_between_batches() {
    use crate::calendar::search::{SearchCaps, SearchPause};
    use std::sync::Arc;
    let (env, h) = five_reviews().await;
    let pause = Arc::new(SearchPause::default());
    let caps = SearchCaps {
        batch: 1,
        pause: Some(pause.clone()),
        ..SearchCaps::default()
    };
    let searching = env
        .handle
        .search_calendar_events_within(search("review", false), caps.clone());
    let others = async {
        // The search read its first batch and holds no reader now: the
        // other reads of the store answer at once.
        pause.read.notified().await;
        let reads = async {
            env.handle.accounts().await.unwrap();
            env.handle
                .calendar_events(crate::calendar::EventQuery {
                    from: h,
                    to: h + 7 * DAY,
                    time_zone: "UTC".into(),
                    show_declined: false,
                })
                .await
                .unwrap()
        };
        let range = tokio::time::timeout(std::time::Duration::from_secs(10), reads)
            .await
            .expect("reads are not held up by a search");
        assert_eq!(range.occurrences.len(), 5);
        pause.go.add_permits(1_000);
    };
    let (found, ()) = tokio::join!(searching, others);
    let found = found.unwrap();
    assert_eq!(found.hits.len(), 5);
    assert!(!found.truncated);

    // A search whose caller went away stops and gives its turns back: the
    // searches dropped while paused leave room for the next one.
    let pause = Arc::new(SearchPause::default());
    let caps = SearchCaps {
        batch: 1,
        pause: Some(pause.clone()),
        ..SearchCaps::default()
    };
    for _ in 0..2 {
        let dropped = env
            .handle
            .search_calendar_events_within(search("review", false), caps.clone());
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), dropped).await;
    }
    let found = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        env.handle.search_calendar_events(search("review", false)),
    )
    .await
    .expect("the turns were given back")
    .unwrap();
    assert_eq!(found.hits.len(), 5);
}

#[tokio::test]
async fn a_cancelled_day_is_never_the_next_time_and_rules_come_in_words() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let now = unix_now();
    let h = now - now.rem_euclid(HOUR);
    // A weekly series whose next day (tomorrow) was called off by the
    // organizer: a changed occurrence with STATUS:CANCELLED and the same
    // title.
    let s0 = h + DAY - 21 * DAY;
    let series = ics(&format!(
        "BEGIN:VEVENT\r\nUID:design\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Design Review\r\n\
         DTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:design\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID:{}\r\n\
         SUMMARY:Design Review\r\nSTATUS:CANCELLED\r\nDTSTART:{}\r\nDTEND:{}\r\nEND:VEVENT\r\n",
        utc(s0),
        utc(s0 + HOUR),
        utc(h + DAY),
        utc(h + DAY),
        utc(h + DAY + HOUR),
    ));
    env.dav.put_item(&work, "design.ics", &series);
    // Only a called-off day matches: it is shown, as cancelled.
    env.dav.put_item(
        &work,
        "offsite.ics",
        &single("offsite", "Offsite", h + 3 * DAY, "STATUS:CANCELLED\r\n"),
    );
    sync_calendars_now(&env).await;

    let found = env
        .handle
        .search_calendar_events(search("design review", false))
        .await
        .unwrap();
    assert_eq!(
        titles(&found),
        [("Design Review", h + 8 * DAY, true)],
        "the next day that is still on: {found:?}"
    );
    let hit = &found.hits[0];
    assert_eq!(
        hit.occurrence.status,
        crate::calendar::EventStatus::Confirmed
    );
    let rule = hit.rule.as_ref().expect("a series comes with its rule");
    assert_eq!(rule.frequency, crate::calendar::Frequency::Weekly);

    let off = env
        .handle
        .search_calendar_events(search("offsite", false))
        .await
        .unwrap();
    assert_eq!(titles(&off), [("Offsite", h + 3 * DAY, true)]);
    assert_eq!(
        off.hits[0].occurrence.status,
        crate::calendar::EventStatus::Cancelled
    );
    assert_eq!(off.hits[0].rule, None);
}

#[tokio::test]
async fn an_all_day_event_keeps_its_day_in_every_zone() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let now = unix_now();
    // Ten days ahead (upcoming in every zone), as a date.
    let day = jiff::Timestamp::from_second(now + 10 * DAY)
        .unwrap()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date();
    let next = day.tomorrow().unwrap();
    let body = ics(&format!(
        "BEGIN:VEVENT\r\nUID:holiday\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Holiday\r\n\
         DTSTART;VALUE=DATE:{}\r\nDTEND;VALUE=DATE:{}\r\nEND:VEVENT\r\n",
        day.strftime("%Y%m%d"),
        next.strftime("%Y%m%d"),
    ));
    env.dav.put_item(&work, "holiday.ics", &body);
    sync_calendars_now(&env).await;
    let mut starts = Vec::new();
    for zone in ["Pacific/Auckland", "UTC", "America/Los_Angeles"] {
        let found = env
            .handle
            .search_calendar_events(EventSearch {
                time_zone: zone.into(),
                ..search("holiday", false)
            })
            .await
            .unwrap();
        assert_eq!(found.hits.len(), 1, "{zone}");
        let o = &found.hits[0].occurrence;
        assert!(o.all_day && found.hits[0].upcoming, "{zone}");
        assert_eq!(
            o.start_date.as_deref(),
            Some(day.strftime("%Y-%m-%d").to_string().as_str()),
            "{zone}: the same day"
        );
        // The day's midnight in the viewer's zone.
        let midnight = day
            .to_zoned(jiff::tz::TimeZone::get(zone).unwrap())
            .unwrap()
            .timestamp()
            .as_second();
        assert_eq!(o.start, midnight, "{zone}");
        starts.push(o.start);
    }
    assert!(starts[0] < starts[1] && starts[1] < starts[2]);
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
