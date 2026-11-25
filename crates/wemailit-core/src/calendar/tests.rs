//! Calendar tests: the parsing table (times, zones, all-day, floating, each
//! rule feature, exceptions, changed occurrences), hostile input and the
//! caps. The store and sync tests are in `store` and `dav`.

use jiff::tz::TimeZone;

use super::event::{index_rows, occurrences, IndexRow, Indexed, Kind};
use super::ical::{self, Unreadable};
use super::{color_index, known_zone, EventStatus};

fn ts(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>()
        .expect("a timestamp")
        .as_second()
}

fn cal(body: &str) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        s.push_str(line);
        s.push_str("\r\n");
    }
    s.push_str("END:VCALENDAR\r\n");
    s
}

fn rows(raw: &str) -> Vec<IndexRow> {
    index_rows(raw.as_bytes()).expect("readable")
}

fn indexed(row: &IndexRow) -> Indexed {
    serde_json::from_str(&row.data).expect("index data")
}

/// Every occurrence's start and end in `[from, to)` seen from `viewer`.
fn starts_in(raw: &str, from: i64, to: i64, viewer: &str) -> Vec<(i64, i64)> {
    let tz = TimeZone::get(viewer).expect("zone");
    let mut out: Vec<(i64, i64)> = rows(raw)
        .iter()
        .flat_map(|r| occurrences(&indexed(r), from, to, &tz, 500).0)
        .map(|o| (o.start, o.end))
        .collect();
    out.sort_unstable();
    out
}

fn year(y: i32) -> (i64, i64) {
    (
        ts(&format!("{y}-01-01T00:00:00Z")),
        ts(&format!("{}-01-01T00:00:00Z", y + 1)),
    )
}

// ---------------------------------------------------------------------------
// Times and zones
// ---------------------------------------------------------------------------

#[test]
fn a_utc_event_keeps_its_times_and_text() {
    let raw = cal("
        BEGIN:VEVENT
        UID:a
        DTSTART:20250106T100000Z
        DTEND:20250106T110000Z
        SUMMARY:Plan\\, review and ship
        LOCATION:Room 2
        STATUS:TENTATIVE
        TRANSP:TRANSPARENT
        END:VEVENT
    ");
    let r = rows(&raw);
    assert_eq!(r.len(), 1);
    let ev = indexed(&r[0]);
    assert_eq!(ev.summary, "Plan, review and ship");
    assert_eq!(ev.location, "Room 2");
    assert_eq!(ev.kind, Kind::Utc);
    assert_eq!(ev.status, EventStatus::Tentative);
    assert!(ev.free);
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "Europe/Berlin"),
        vec![(ts("2025-01-06T10:00:00Z"), ts("2025-01-06T11:00:00Z"))]
    );
    // The span covers the event.
    assert!(r[0].span_start <= ts("2025-01-06T10:00:00Z"));
    assert!(r[0].span_end > ts("2025-01-06T11:00:00Z"));
}

#[test]
fn folded_lines_are_unfolded() {
    let raw = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART:20250106T100000Z\r\nSUMMARY:Long \r\n title\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(indexed(&rows(raw)[0]).summary, "Long title");
}

#[test]
fn a_zoned_event_crosses_the_change_to_summer_time() {
    // 09:00 in Berlin every Monday: 08:00 UTC before 30 March, 07:00 after.
    let raw = cal("
        BEGIN:VEVENT
        UID:w
        DTSTART;TZID=Europe/Berlin:20250324T090000
        DTEND;TZID=Europe/Berlin:20250324T093000
        RRULE:FREQ=WEEKLY;COUNT=2
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "UTC"),
        vec![
            (ts("2025-03-24T08:00:00Z"), ts("2025-03-24T08:30:00Z")),
            (ts("2025-03-31T07:00:00Z"), ts("2025-03-31T07:30:00Z")),
        ]
    );
}

#[test]
fn a_time_in_the_spring_gap_is_moved_forward() {
    // 02:30 does not exist in Berlin on 30 March 2025: read as 03:30 CEST.
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;TZID=Europe/Berlin:20250330T023000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got = starts_in(&raw, from, to, "UTC");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, ts("2025-03-30T01:30:00Z"));
}

#[test]
fn a_windows_zone_name_is_understood() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;TZID=W. Europe Standard Time:20250106T090000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "UTC")[0].0,
        ts("2025-01-06T08:00:00Z")
    );
}

#[test]
fn a_prefixed_zone_name_is_understood() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;TZID=/mozilla.org/20050126_1/Europe/Berlin:20250106T090000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "UTC")[0].0,
        ts("2025-01-06T08:00:00Z")
    );
}

#[test]
fn an_unknown_zone_name_uses_its_vtimezone_rules() {
    let raw = cal("
        BEGIN:VTIMEZONE
        TZID:Office Time
        BEGIN:STANDARD
        DTSTART:19701025T030000
        RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU
        TZOFFSETFROM:+0200
        TZOFFSETTO:+0100
        END:STANDARD
        BEGIN:DAYLIGHT
        DTSTART:19700329T020000
        RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU
        TZOFFSETFROM:+0100
        TZOFFSETTO:+0200
        END:DAYLIGHT
        END:VTIMEZONE
        BEGIN:VEVENT
        UID:w
        DTSTART;TZID=Office Time:20250106T090000
        END:VEVENT
        BEGIN:VEVENT
        UID:s
        DTSTART;TZID=Office Time:20250707T090000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![ts("2025-01-06T08:00:00Z"), ts("2025-07-07T07:00:00Z")]
    );
}

#[test]
fn a_zone_that_cannot_be_read_makes_the_time_floating() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;TZID=Nowhere/Special:20250106T090000
        END:VEVENT
    ");
    assert_eq!(indexed(&rows(&raw)[0]).kind, Kind::Floating);
}

#[test]
fn a_floating_time_is_placed_in_the_viewers_zone() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T090000
        DTEND:20250106T100000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "America/New_York")[0].0,
        ts("2025-01-06T14:00:00Z")
    );
    assert_eq!(
        starts_in(&raw, from, to, "UTC")[0].0,
        ts("2025-01-06T09:00:00Z")
    );
    // The span is widened so either viewer finds it.
    let r = rows(&raw);
    assert!(r[0].span_start <= ts("2025-01-05T19:00:00Z"));
    assert!(r[0].span_end >= ts("2025-01-07T00:00:00Z"));
}

#[test]
fn all_day_events_keep_their_days() {
    let raw = cal("
        BEGIN:VEVENT
        UID:one
        DTSTART;VALUE=DATE:20250106
        END:VEVENT
        BEGIN:VEVENT
        UID:three
        DTSTART;VALUE=DATE:20250106
        DTEND;VALUE=DATE:20250109
        END:VEVENT
    ");
    let tz = TimeZone::get("Europe/Berlin").unwrap();
    let (from, to) = year(2025);
    let r = rows(&raw);
    let one = occurrences(&indexed(&r[0]), from, to, &tz, 10).0;
    let three = occurrences(&indexed(&r[1]), from, to, &tz, 10).0;
    let day = super::time::days_from_civil(2025, 1, 6).unwrap();
    assert_eq!(one[0].days, Some((day, day + 1)));
    assert_eq!(three[0].days, Some((day, day + 3)));
    // Midnight in the viewer's zone.
    assert_eq!(one[0].start, ts("2025-01-05T23:00:00Z"));
    assert_eq!(three[0].end, ts("2025-01-08T23:00:00Z"));
}

#[test]
fn a_duration_gives_the_end() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        DURATION:PT1H30M
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(
        starts_in(&raw, from, to, "UTC"),
        vec![(ts("2025-01-06T10:00:00Z"), ts("2025-01-06T11:30:00Z"))]
    );
}

#[test]
fn an_end_before_the_start_is_not_trusted() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        DTEND:20250106T090000Z
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got = starts_in(&raw, from, to, "UTC");
    assert_eq!(got.len(), 1);
    assert!(got[0].1 >= got[0].0);
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[test]
fn a_daily_rule_with_a_count() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=DAILY;COUNT=5
        END:VEVENT
    ");
    let (from, to) = year(2025);
    assert_eq!(starts_in(&raw, from, to, "UTC").len(), 5);
}

#[test]
fn a_weekly_rule_on_three_days_until_a_date() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL=20250117T235959Z
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    let want: Vec<i64> = ["06", "08", "10", "13", "15", "17"]
        .iter()
        .map(|d| ts(&format!("2025-01-{d}T10:00:00Z")))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn every_other_week() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=3
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-01-06T10:00:00Z"),
            ts("2025-01-20T10:00:00Z"),
            ts("2025-02-03T10:00:00Z"),
        ]
    );
}

#[test]
fn the_last_friday_of_each_month() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250131T100000Z
        RRULE:FREQ=MONTHLY;BYDAY=-1FR;COUNT=4
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-01-31T10:00:00Z"),
            ts("2025-02-28T10:00:00Z"),
            ts("2025-03-28T10:00:00Z"),
            ts("2025-04-25T10:00:00Z"),
        ]
    );
}

#[test]
fn the_31st_skips_shorter_months() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250131T100000Z
        RRULE:FREQ=MONTHLY;BYMONTHDAY=31;COUNT=3
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-01-31T10:00:00Z"),
            ts("2025-03-31T10:00:00Z"),
            ts("2025-05-31T10:00:00Z"),
        ]
    );
}

#[test]
fn the_last_day_of_the_month_counts_from_the_end() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250131T100000Z
        RRULE:FREQ=MONTHLY;BYMONTHDAY=-1;COUNT=2
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![ts("2025-01-31T10:00:00Z"), ts("2025-02-28T10:00:00Z")]
    );
}

#[test]
fn the_29th_of_february_only_in_leap_years() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;VALUE=DATE:20240229
        RRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29;COUNT=3
        END:VEVENT
    ");
    let tz = TimeZone::UTC;
    let ev = indexed(&rows(&raw)[0]);
    let got = occurrences(
        &ev,
        ts("2024-01-01T00:00:00Z"),
        ts("2033-01-01T00:00:00Z"),
        &tz,
        50,
    )
    .0;
    let days: Vec<i64> = got.iter().filter_map(|o| o.days.map(|d| d.0)).collect();
    let want: Vec<i64> = [2024, 2028, 2032]
        .iter()
        .map(|y| super::time::days_from_civil(*y, 2, 29).unwrap())
        .collect();
    assert_eq!(days, want);
}

#[test]
fn the_last_weekday_of_the_month_by_set_position() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250131T100000Z
        RRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=5
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-01-31T10:00:00Z"),
            ts("2025-02-28T10:00:00Z"),
            ts("2025-03-31T10:00:00Z"),
            ts("2025-04-30T10:00:00Z"),
            ts("2025-05-30T10:00:00Z"),
        ]
    );
}

#[test]
fn the_second_tuesday_of_november_each_year() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20231114T100000Z
        RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=2TU;COUNT=3
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    let got: Vec<i64> = occurrences(
        &ev,
        ts("2023-01-01T00:00:00Z"),
        ts("2026-01-01T00:00:00Z"),
        &TimeZone::UTC,
        50,
    )
    .0
    .into_iter()
    .map(|o| o.start)
    .collect();
    assert_eq!(
        got,
        vec![
            ts("2023-11-14T10:00:00Z"),
            ts("2024-11-12T10:00:00Z"),
            ts("2025-11-11T10:00:00Z"),
        ]
    );
}

#[test]
fn exdate_removes_and_rdate_adds() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=DAILY;COUNT=5
        EXDATE:20250108T100000Z
        RDATE:20250120T100000Z
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    let want: Vec<i64> = ["06", "07", "09", "10", "20"]
        .iter()
        .map(|d| ts(&format!("2025-01-{d}T10:00:00Z")))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn a_zoned_exdate_matches_its_occurrence() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART;TZID=Europe/Berlin:20250106T090000
        RRULE:FREQ=DAILY;COUNT=3
        EXDATE;TZID=Europe/Berlin:20250107T090000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![ts("2025-01-06T08:00:00Z"), ts("2025-01-08T08:00:00Z")]
    );
}

#[test]
fn a_changed_occurrence_replaces_the_original() {
    let raw = cal("
        BEGIN:VEVENT
        UID:series
        DTSTART:20250106T100000Z
        DTEND:20250106T110000Z
        RRULE:FREQ=DAILY;COUNT=3
        SUMMARY:Stand-up
        END:VEVENT
        BEGIN:VEVENT
        UID:series
        RECURRENCE-ID:20250107T100000Z
        DTSTART:20250107T150000Z
        DTEND:20250107T160000Z
        SUMMARY:Stand-up (moved)
        END:VEVENT
    ");
    let r = rows(&raw);
    assert_eq!(r.len(), 2);
    let changed = indexed(&r[1]);
    assert!(changed.repeats);
    assert_eq!(changed.recurrence_key, Some(ts("2025-01-07T10:00:00Z")));
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-01-06T10:00:00Z"),
            ts("2025-01-07T15:00:00Z"),
            ts("2025-01-08T10:00:00Z"),
        ]
    );
    let details: super::event::Details = serde_json::from_str(&r[1].details).unwrap();
    assert_eq!(details.original_start, Some(ts("2025-01-07T10:00:00Z")));
    assert!(details.rule.is_some());
}

#[test]
fn a_rule_that_cannot_be_expanded_shows_its_first_occurrence() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=HOURLY;COUNT=10
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    assert!(ev.rule_unsupported);
    assert!(ev.rule.is_none());
    let (from, to) = year(2025);
    assert_eq!(starts_in(&raw, from, to, "UTC").len(), 1);
}

#[test]
fn a_broken_rule_is_unsupported_too() {
    for rule in [
        "FREQ=DAILY;INTERVAL=0",
        "FREQ=DAILY;COUNT=0",
        "FREQ=DAILY;FREQ=WEEKLY",
        "FREQ=WEEKLY;BYDAY=XX",
        "INTERVAL=2",
        "FREQ=DAILY;INTERVAL=99999999",
    ] {
        let raw = cal(&format!(
            "BEGIN:VEVENT\nDTSTART:20250106T100000Z\nRRULE:{rule}\nEND:VEVENT"
        ));
        let ev = indexed(&rows(&raw)[0]);
        assert!(ev.rule_unsupported, "{rule}");
    }
}

#[test]
fn an_endless_series_is_capped_per_event() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20200106T100000Z
        RRULE:FREQ=DAILY
        END:VEVENT
    ");
    let r = rows(&raw);
    assert_eq!(r[0].span_end, i64::MAX);
    let ev = indexed(&r[0]);
    // Years later, the window still answers quickly.
    let from = ts("2031-01-01T00:00:00Z");
    let to = from + super::MAX_RANGE_SECONDS;
    let (all, capped) = occurrences(&ev, from, to, &TimeZone::UTC, 400);
    assert_eq!(all.len(), 62);
    assert!(!capped);
    let (some, capped) = occurrences(&ev, from, to, &TimeZone::UTC, 10);
    assert_eq!(some.len(), 10);
    assert!(capped);
}

#[test]
fn a_huge_count_far_from_the_start_ends() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20000101T000000Z
        RRULE:FREQ=DAILY;COUNT=4000000000
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    let from = ts("2900-01-01T00:00:00Z");
    // Bounded by the period cap: no panic, no endless loop.
    let (got, _) = occurrences(&ev, from, from + 86_400 * 7, &TimeZone::UTC, 400);
    assert!(got.len() <= 8);
}

// ---------------------------------------------------------------------------
// Hostile input
// ---------------------------------------------------------------------------

#[test]
fn not_a_calendar_is_refused() {
    assert_eq!(
        index_rows(b"BEGIN:VCARD\r\nEND:VCARD\r\n").unwrap_err(),
        Unreadable::NotCalendar
    );
    assert_eq!(index_rows(b"").unwrap_err(), Unreadable::NotCalendar);
    assert_eq!(
        index_rows(b"<html>hello</html>").unwrap_err(),
        Unreadable::NotCalendar
    );
}

#[test]
fn unbalanced_components_are_broken() {
    assert_eq!(
        index_rows(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VCALENDAR\r\n").unwrap_err(),
        Unreadable::Broken
    );
    assert_eq!(
        index_rows(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n").unwrap_err(),
        Unreadable::Broken
    );
}

#[test]
fn deep_nesting_is_too_large() {
    let mut raw = String::from("BEGIN:VCALENDAR\r\n");
    for _ in 0..10 {
        raw.push_str("BEGIN:X\r\n");
    }
    assert_eq!(
        index_rows(raw.as_bytes()).unwrap_err(),
        Unreadable::TooLarge
    );
}

#[test]
fn too_many_lines_or_components_are_too_large() {
    let mut raw = String::from("BEGIN:VCALENDAR\r\n");
    for _ in 0..=ical::MAX_LINES {
        raw.push_str("X:1\r\n");
    }
    raw.push_str("END:VCALENDAR\r\n");
    assert_eq!(
        index_rows(raw.as_bytes()).unwrap_err(),
        Unreadable::TooLarge
    );
    let mut many = String::from("BEGIN:VCALENDAR\r\n");
    for _ in 0..=ical::MAX_COMPONENTS {
        many.push_str("BEGIN:VEVENT\r\nEND:VEVENT\r\n");
    }
    many.push_str("END:VCALENDAR\r\n");
    assert_eq!(
        index_rows(many.as_bytes()).unwrap_err(),
        Unreadable::TooLarge
    );
}

#[test]
fn a_huge_folded_line_is_too_large_and_unfolding_is_linear() {
    let mut raw = String::from("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:x");
    // Many short continuation lines: quadratic unfolding would show here.
    for _ in 0..50_000 {
        raw.push_str("\r\n abcdefgh");
    }
    raw.push_str("\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    let started = std::time::Instant::now();
    assert_eq!(
        index_rows(raw.as_bytes()).unwrap_err(),
        Unreadable::TooLarge
    );
    assert!(started.elapsed().as_secs() < 5);
}

#[test]
fn tasks_alone_are_no_event() {
    let raw = cal("
        BEGIN:VTODO
        SUMMARY:Buy milk
        END:VTODO
    ");
    assert_eq!(index_rows(raw.as_bytes()).unwrap_err(), Unreadable::NoEvent);
    // An event without a start is left out too.
    let raw = cal("
        BEGIN:VEVENT
        SUMMARY:When?
        END:VEVENT
    ");
    assert_eq!(index_rows(raw.as_bytes()).unwrap_err(), Unreadable::NoEvent);
}

#[test]
fn bad_dates_never_panic() {
    for value in [
        "DTSTART:99999999T999999Z",
        "DTSTART:20251301T100000Z",
        "DTSTART:20250230T100000Z",
        "DTSTART:2025",
        "DTSTART:",
        "DTSTART;VALUE=DATE:0000000",
        "DTSTART;TZID=:20250106T090000",
        "DTSTART:00010101T000000Z\nRRULE:FREQ=YEARLY;BYMONTH=13",
        "DTSTART:99991231T235959Z\nRRULE:FREQ=DAILY;COUNT=10",
        "DTSTART:20250106T100000Z\nDURATION:P99999999W",
        "DTSTART:20250106T100000Z\nDTEND:99991231T235959Z",
    ] {
        let raw = cal(&format!("BEGIN:VEVENT\n{value}\nEND:VEVENT"));
        if let Ok(rows) = index_rows(raw.as_bytes()) {
            for r in rows {
                let ev = indexed(&r);
                let _ = occurrences(&ev, i64::MIN / 4, i64::MAX / 4, &TimeZone::UTC, 10);
                let _ = occurrences(&ev, 0, 86_400, &TimeZone::UTC, 10);
            }
        }
    }
}

#[test]
fn hidden_and_bidi_characters_are_removed_from_text() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        SUMMARY:Pay \u{202E}gnp.exe\u{200B} now\u{0007}
        END:VEVENT
    ");
    let summary = indexed(&rows(&raw)[0]).summary;
    assert!(!summary.contains('\u{202E}'));
    assert!(!summary.contains('\u{200B}'));
    assert!(!summary.contains('\u{0007}'));
    assert!(summary.starts_with("Pay "));
}

#[test]
fn long_text_is_cut_to_its_limit() {
    let long = "x".repeat(super::MAX_SUMMARY_CHARS * 3);
    let raw = cal(&format!(
        "BEGIN:VEVENT\nDTSTART:20250106T100000Z\nSUMMARY:{long}\nEND:VEVENT"
    ));
    assert!(indexed(&rows(&raw)[0]).summary.chars().count() <= super::MAX_SUMMARY_CHARS);
}

#[test]
fn attendees_keep_only_plain_addresses() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        ORGANIZER;CN=Mira:mailto:mira@example.com
        ATTENDEE;CN=Quinn;PARTSTAT=ACCEPTED;ROLE=CHAIR:mailto:quinn@example.org
        ATTENDEE;CN=Link:https://evil.example/track
        END:VEVENT
    ");
    let details: super::event::Details = serde_json::from_str(&rows(&raw)[0].details).unwrap();
    assert_eq!(
        details
            .organizer
            .as_ref()
            .and_then(|p| p.address.as_deref()),
        Some("mira@example.com")
    );
    assert_eq!(details.attendees.len(), 2);
    assert_eq!(details.attendees[0].status, Some(super::PartStat::Accepted));
    assert_eq!(details.attendees[0].role, Some(super::Role::Chair));
    assert_eq!(details.attendees[1].address, None);
}

#[test]
fn an_html_description_stays_text() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        DESCRIPTION:<b>Bring</b> <img src=https://track.example/x.png>\\nline two
        END:VEVENT
    ");
    let details: super::event::Details = serde_json::from_str(&rows(&raw)[0].details).unwrap();
    assert!(details.description.contains("<b>Bring</b>"));
    assert!(details.description.contains("line two"));
}

// ---------------------------------------------------------------------------
// Colours and zones
// ---------------------------------------------------------------------------

#[test]
fn colours_follow_the_server_else_the_position() {
    for i in 0..12 {
        let c = color_index(None, i);
        assert!((1..=6).contains(&c));
    }
    assert_ne!(color_index(None, 0), color_index(None, 1));
    // Grey and garbage fall back to the position.
    assert_eq!(color_index(Some("#808080"), 2), color_index(None, 2));
    assert_eq!(color_index(Some("javascript:"), 2), color_index(None, 2));
    let red = color_index(Some("#ff0000"), 0);
    assert!((1..=6).contains(&red));
    assert_eq!(color_index(Some("#FF0000FF"), 5), red);
}

#[test]
fn only_a_checked_server_colour_is_passed_on() {
    use super::normal_color;
    assert_eq!(normal_color("#3366CC").as_deref(), Some("#3366cc"));
    assert_eq!(normal_color("#3366CCFF").as_deref(), Some("#3366cc"));
    assert_eq!(normal_color("red"), None);
    assert_eq!(normal_color("#33\"><script>"), None);
    assert_eq!(normal_color("url(https://x.example)"), None);
}

#[test]
fn only_known_iana_zones_are_taken() {
    assert!(known_zone("Europe/Berlin"));
    assert!(known_zone("UTC"));
    assert!(!known_zone("Mars/Olympus"));
    assert!(!known_zone("../../etc/passwd"));
    assert!(!known_zone(&"A".repeat(100)));
    assert!(!known_zone(""));
}

// ---------------------------------------------------------------------------
// Review fixes: multibyte input, bounded work, stable keys, local times
// ---------------------------------------------------------------------------

use super::event::{day_text, local_text, occurrences_within, Details, MAX_ROW_DATA_BYTES};
use super::rrule::{
    self, empty_run_limit, Budget, Freq, ParsedRule, Starts, ITEM_WORK, RANGE_WORK,
};

fn rule_of(value: &str) -> rrule::Rule {
    match rrule::parse(value, |_| None) {
        ParsedRule::Supported(rule, _) => rule,
        ParsedRule::Unsupported => panic!("{value} should be supported"),
    }
}

#[test]
fn multibyte_rules_never_panic() {
    for rule in [
        "FREQ=WEEKLY;BYDAY=\u{20AC}",
        "FREQ=MONTHLY;BYDAY=a\u{20AC}",
        "FREQ=MONTHLY;BYDAY=1\u{20AC}",
        "FREQ=MONTHLY;BYDAY=\u{20AC}MO",
        "FREQ=WEEKLY;WKST=\u{20AC}",
        "FREQ=DAILY;UNTIL=2025010\u{20AC}T000000Z",
        "FREQ=DAILY;BYMONTHDAY=\u{20AC}",
    ] {
        assert_eq!(
            rrule::parse(rule, |_| None),
            ParsedRule::Unsupported,
            "{rule}"
        );
        let raw = cal(&format!(
            "BEGIN:VEVENT\nDTSTART:20250106T100000Z\nRRULE:{rule}\nEND:VEVENT"
        ));
        let ev = indexed(&rows(&raw)[0]);
        assert!(ev.rule_unsupported, "{rule}");
    }
    // Bytes that are not UTF-8 at all.
    let mut raw =
        cal("BEGIN:VEVENT\nDTSTART:20250106T100000Z\nRRULE:FREQ=WEEKLY;BYDAY=XX\nEND:VEVENT")
            .into_bytes();
    let at = raw.windows(2).position(|w| w == b"XX").unwrap();
    raw[at] = 0xE2;
    raw[at + 1] = 0x82;
    let _ = index_rows(&raw);
}

#[test]
fn a_hostile_vtimezone_never_panics() {
    for (dtstart, rule) in [
        ("19700101T00000\u{E9}", "FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU"),
        ("19700101T020000", "FREQ=YEARLY;BYMONTH=3;BYDAY=\u{20AC}"),
        ("19700101T020000", "FREQ=YEARLY;BYMONTH=3;BYDAY=-1\u{20AC}"),
        (
            "1970\u{20AC}101T020000",
            "FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU",
        ),
        ("\u{E9}", "FREQ=YEARLY"),
    ] {
        let raw = cal(&format!(
            "BEGIN:VTIMEZONE
            TZID:Hostile Zone
            BEGIN:STANDARD
            DTSTART:{dtstart}
            TZOFFSETFROM:+0200
            TZOFFSETTO:+0100
            RRULE:{rule}
            END:STANDARD
            BEGIN:DAYLIGHT
            DTSTART:{dtstart}
            TZOFFSETFROM:+0100
            TZOFFSETTO:+0200
            RRULE:{rule}
            END:DAYLIGHT
            END:VTIMEZONE
            BEGIN:VEVENT
            DTSTART;TZID=Hostile Zone:20250106T090000
            RRULE:FREQ=DAILY;COUNT=3
            END:VEVENT"
        ));
        let r = rows(&raw);
        let (from, to) = year(2025);
        let _ = occurrences(&indexed(&r[0]), from, to, &TimeZone::UTC, 10);
    }
}

#[test]
fn many_observances_are_cut_and_read() {
    use std::fmt::Write as _;
    let mut body = String::from("BEGIN:VTIMEZONE\nTZID:Busy Zone\n");
    for i in 0..1_500 {
        let y = 1900 + i % 120;
        let _ = write!(
            body,
            "BEGIN:STANDARD\nDTSTART:{y}0101T000000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0100\nEND:STANDARD\n"
        );
    }
    body.push_str(
        "END:VTIMEZONE\nBEGIN:VEVENT\nDTSTART;TZID=Busy Zone:20250106T090000\nRRULE:FREQ=DAILY;COUNT=20\nEND:VEVENT",
    );
    let r = rows(&cal(&body));
    let (from, to) = year(2025);
    assert_eq!(
        occurrences(&indexed(&r[0]), from, to, &TimeZone::UTC, 50)
            .0
            .len(),
        20
    );
}

/// A tiny generator: the same bytes on every run.
fn next(seed: &mut u64) -> usize {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    usize::try_from(*seed >> 33).unwrap_or(0)
}

#[test]
fn random_bytes_in_a_calendar_never_panic() {
    let base = cal("
        BEGIN:VTIMEZONE
        TZID:Custom
        BEGIN:STANDARD
        DTSTART:19701025T030000
        TZOFFSETFROM:+0200
        TZOFFSETTO:+0100
        RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU
        END:STANDARD
        END:VTIMEZONE
        BEGIN:VEVENT
        UID:fuzz
        DTSTART;TZID=Custom:20250106T090000
        DTEND;TZID=Custom:20250106T100000
        RRULE:FREQ=MONTHLY;BYDAY=2TU,-1FR;BYSETPOS=1;COUNT=40
        EXDATE;TZID=Custom:20250211T090000
        RDATE;VALUE=DATE:20250301
        SUMMARY:Fuzz
        END:VEVENT
        BEGIN:VEVENT
        UID:fuzz
        RECURRENCE-ID;TZID=Custom:20250114T090000
        DTSTART;TZID=Custom:20250114T110000
        END:VEVENT
    ")
    .into_bytes();
    let noise: &[&[u8]] = &[
        "\u{20AC}".as_bytes(),
        "\u{E9}".as_bytes(),
        b"\xff",
        b"\xe2\x82",
        b";",
        b"=",
        b":",
        b"-",
        b"9",
        b"\r\n ",
    ];
    let mut seed = 7_u64;
    let (from, to) = year(2025);
    for _ in 0..1_500 {
        let mut raw = base.clone();
        for _ in 0..=next(&mut seed) % 4 {
            let at = next(&mut seed) % raw.len();
            let what = noise[next(&mut seed) % noise.len()];
            let end = if next(&mut seed).is_multiple_of(2) {
                at
            } else {
                (at + what.len()).min(raw.len())
            };
            raw.splice(at..end, what.iter().copied());
        }
        if let Ok(rows) = index_rows(&raw) {
            for r in rows {
                let _ = occurrences(&indexed(&r), from, to, &TimeZone::UTC, 50);
            }
        }
    }
}

#[test]
fn a_rule_that_never_matches_stops_early() {
    // One start a month, so a second position never picks one.
    let rule = rule_of("FREQ=MONTHLY;BYMONTHDAY=1;BYSETPOS=2");
    let start = ts("2025-01-01T09:00:00Z");
    let budget = Budget::new(ITEM_WORK);
    let mut starts = Starts::new(&rule, start, None, &budget);
    let got: Vec<i64> = starts.by_ref().collect();
    assert_eq!(got, vec![start], "only the event's own start");
    assert!(starts.capped);
    let used = budget.used(ITEM_WORK);
    let limit = u64::try_from(empty_run_limit(Freq::Monthly)).unwrap();
    assert!(used <= limit + 2, "{used} periods paid for");
    // Stored, it is shown at its first occurrence only.
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250101T090000Z
        RRULE:FREQ=MONTHLY;BYMONTHDAY=1;BYSETPOS=2
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    assert!(ev.rule_unsupported);
    assert!(ev.rule.is_none());
}

#[test]
fn a_range_far_from_the_start_pays_only_for_its_window() {
    // A daily rule that matches only on the 13th, asked for decades later.
    let rule = rule_of("FREQ=DAILY;BYMONTHDAY=13");
    let start = ts("2000-01-13T09:00:00Z");
    let from = ts("2090-01-01T00:00:00Z");
    let to = from + super::MAX_RANGE_SECONDS;
    let budget = Budget::new(ITEM_WORK);
    let got: Vec<i64> = Starts::new(&rule, start, Some(from), &budget)
        .with_horizon(to)
        .skip_while(|s| *s < from)
        .take_while(|s| *s < to)
        .collect();
    assert_eq!(got.len(), 2);
    assert!(budget.used(ITEM_WORK) < 100, "{}", budget.used(ITEM_WORK));
}

#[test]
fn a_count_is_settled_once_when_stored() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=DAILY;COUNT=1000
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    assert!(!ev.rule_unsupported);
    assert_eq!(ev.last, Some(ts("2025-01-06T10:00:00Z") + 999 * 86_400));
    // A range after the last start costs next to nothing.
    let from = ts("2030-01-01T00:00:00Z");
    let budget = Budget::new(RANGE_WORK);
    let (got, capped) =
        occurrences_within(&ev, from, from + 30 * 86_400, &TimeZone::UTC, 400, &budget);
    assert_eq!(got.len(), 0);
    assert!(!capped);
    assert!(budget.used(RANGE_WORK) < 10, "{}", budget.used(RANGE_WORK));
    // A count too long to count within the budget is given up on.
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20000101T000000Z
        RRULE:FREQ=DAILY;COUNT=4000000000
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    assert!(ev.rule_unsupported);
    assert!(ev.rule.is_none());
}

#[test]
fn the_events_of_a_range_share_one_budget() {
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20000103T100000Z
        RRULE:FREQ=DAILY
        END:VEVENT
    ");
    let ev = indexed(&rows(&raw)[0]);
    let from = ts("2025-01-01T00:00:00Z");
    let budget = Budget::new(200);
    let mut capped_any = false;
    for _ in 0..20 {
        let (_, capped) =
            occurrences_within(&ev, from, from + 30 * 86_400, &TimeZone::UTC, 400, &budget);
        capped_any |= capped;
    }
    assert!(budget.spent());
    assert!(capped_any);
}

#[test]
fn repeated_by_values_are_read_once() {
    let rule = rule_of("FREQ=WEEKLY;BYDAY=MO,MO,MO,TU,MO");
    assert_eq!(rule.by_day.len(), 2);
    let raw = cal("
        BEGIN:VEVENT
        DTSTART:20250106T100000Z
        RRULE:FREQ=WEEKLY;BYDAY=MO,MO,MO;COUNT=3
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got = starts_in(&raw, from, to, "UTC");
    assert_eq!(got.len(), 3);
    assert_eq!(got[2].0, ts("2025-01-20T10:00:00Z"));
}

#[test]
fn impossible_rules_are_unsupported() {
    for rule in [
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
        "FREQ=YEARLY;BYMONTH=4,6;BYMONTHDAY=31,-31",
        "FREQ=DAILY;BYSETPOS=2",
        "FREQ=WEEKLY;BYDAY=MO;BYSETPOS=8",
        "FREQ=MONTHLY;BYSETPOS=32,-40",
    ] {
        assert_eq!(
            rrule::parse(rule, |_| None),
            ParsedRule::Unsupported,
            "{rule}"
        );
    }
    // A possible pair among impossible ones is kept.
    assert!(matches!(
        rrule::parse("FREQ=YEARLY;BYMONTH=2,3;BYMONTHDAY=30", |_| None),
        ParsedRule::Supported(..)
    ));
    // Positions past the period's size are dropped, the others kept.
    assert_eq!(
        rule_of("FREQ=WEEKLY;BYDAY=MO,TU;BYSETPOS=1,9").by_set_pos,
        vec![1]
    );
}

#[test]
fn a_utc_until_on_an_all_day_series_keeps_its_last_day() {
    let days = |until: &str| -> Vec<String> {
        let raw = cal(&format!(
            "BEGIN:VEVENT\nDTSTART;VALUE=DATE:20250106\nDTEND;VALUE=DATE:20250107\nRRULE:FREQ=DAILY;UNTIL={until}\nEND:VEVENT"
        ));
        let ev = indexed(&rows(&raw)[0]);
        let (from, to) = year(2025);
        occurrences(&ev, from, to, &TimeZone::UTC, 50)
            .0
            .into_iter()
            .map(|o| day_text(o.days.expect("all day").0))
            .collect()
    };
    // Written east of UTC: the 9th's local midnight is 23:00 UTC on the 8th.
    assert_eq!(
        days("20250108T230000Z"),
        ["2025-01-06", "2025-01-07", "2025-01-08", "2025-01-09"]
    );
    // Midnight UTC, or a date: that day is the last.
    assert_eq!(
        days("20250108T000000Z"),
        ["2025-01-06", "2025-01-07", "2025-01-08"]
    );
    assert_eq!(days("20250108"), ["2025-01-06", "2025-01-07", "2025-01-08"]);
}

#[test]
fn an_exdate_in_the_spring_gap_removes_its_occurrence() {
    // 02:30 does not exist in Berlin on 30 March 2025.
    let raw = cal("
        BEGIN:VEVENT
        UID:gap
        DTSTART;TZID=Europe/Berlin:20250329T023000
        RRULE:FREQ=DAILY;COUNT=3
        EXDATE;TZID=Europe/Berlin:20250330T023000
        END:VEVENT
    ");
    let (from, to) = year(2025);
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![ts("2025-03-29T01:30:00Z"), ts("2025-03-31T00:30:00Z")]
    );
    // A changed occurrence in the gap replaces it too.
    let raw = cal("
        BEGIN:VEVENT
        UID:gap
        DTSTART;TZID=Europe/Berlin:20250329T023000
        RRULE:FREQ=DAILY;COUNT=3
        END:VEVENT
        BEGIN:VEVENT
        UID:gap
        RECURRENCE-ID;TZID=Europe/Berlin:20250330T023000
        DTSTART;TZID=Europe/Berlin:20250330T120000
        END:VEVENT
    ");
    let got: Vec<i64> = starts_in(&raw, from, to, "UTC")
        .into_iter()
        .map(|o| o.0)
        .collect();
    assert_eq!(
        got,
        vec![
            ts("2025-03-29T01:30:00Z"),
            ts("2025-03-30T10:00:00Z"),
            ts("2025-03-31T00:30:00Z"),
        ]
    );
}

#[test]
fn floating_and_all_day_original_starts_keep_their_local_time() {
    let raw = cal("
        BEGIN:VEVENT
        UID:f
        DTSTART:20250106T090000
        RRULE:FREQ=DAILY;COUNT=3
        END:VEVENT
        BEGIN:VEVENT
        UID:f
        RECURRENCE-ID:20250107T090000
        DTSTART:20250107T140000
        END:VEVENT
        BEGIN:VEVENT
        UID:d
        DTSTART;VALUE=DATE:20250106
        RRULE:FREQ=DAILY;COUNT=3
        END:VEVENT
        BEGIN:VEVENT
        UID:d
        RECURRENCE-ID;VALUE=DATE:20250107
        DTSTART;VALUE=DATE:20250110
        END:VEVENT
        BEGIN:VEVENT
        UID:z
        DTSTART;TZID=Europe/Berlin:20250106T090000
        RRULE:FREQ=DAILY;COUNT=3
        END:VEVENT
        BEGIN:VEVENT
        UID:z
        RECURRENCE-ID;TZID=Europe/Berlin:20250107T090000
        DTSTART;TZID=Europe/Berlin:20250107T140000
        END:VEVENT
    ");
    let r = rows(&raw);
    let local: Vec<Option<String>> = r
        .iter()
        .map(|row| {
            serde_json::from_str::<Details>(&row.details)
                .unwrap()
                .original_start_local
        })
        .collect();
    assert_eq!(
        local,
        vec![
            None,
            Some("2025-01-07T09:00:00".to_owned()),
            None,
            Some("2025-01-07".to_owned()),
            None,
            None,
        ]
    );
    assert_eq!(local_text(0), "1970-01-01T00:00:00");
    assert_eq!(local_text(indexed(&r[0]).start), "2025-01-06T09:00:00");
}

#[test]
fn event_keys_stay_when_an_item_changes() {
    let before = rows(&cal("
        BEGIN:VEVENT
        UID:k
        DTSTART:20250106T100000Z
        RRULE:FREQ=DAILY;COUNT=3
        SUMMARY:Before
        END:VEVENT
        BEGIN:VEVENT
        UID:k
        RECURRENCE-ID:20250107T100000Z
        DTSTART:20250107T150000Z
        END:VEVENT
    "));
    let after = rows(&cal("
        BEGIN:VEVENT
        UID:k
        RECURRENCE-ID:20250107T100000Z
        DTSTART:20250107T160000Z
        SUMMARY:Moved again
        END:VEVENT
        BEGIN:VEVENT
        UID:k
        DTSTART:20250106T110000Z
        RRULE:FREQ=DAILY;COUNT=4
        SUMMARY:After
        END:VEVENT
    "));
    assert_ne!(before[0].key, before[1].key);
    assert_eq!(before[0].key, after[1].key);
    assert_eq!(before[1].key, after[0].key);
    // Two events with the same UID and no RECURRENCE-ID still get keys of
    // their own.
    let twins = rows(&cal("
        BEGIN:VEVENT
        UID:t
        DTSTART:20250106T100000Z
        END:VEVENT
        BEGIN:VEVENT
        UID:t
        DTSTART:20250107T100000Z
        END:VEVENT
    "));
    assert_ne!(twins[0].key, twins[1].key);
}

#[test]
fn a_row_with_too_many_dates_is_cut_to_its_size() {
    use std::fmt::Write as _;
    let wide = "\u{1D11E}".repeat(super::MAX_SUMMARY_CHARS);
    let mut body = format!(
        "BEGIN:VEVENT\nUID:big\nDTSTART:20250106T100000Z\nRRULE:FREQ=DAILY\nSUMMARY:{wide}\nLOCATION:{wide}\n"
    );
    let first = ts("2025-01-06T10:00:00Z");
    let t = |s: i64| {
        jiff::Timestamp::from_second(s)
            .unwrap()
            .strftime("%Y%m%dT%H%M%SZ")
            .to_string()
    };
    for i in 0..super::MAX_DATES {
        let at = first + i64::try_from(i).unwrap() * 86_400;
        let _ = write!(body, "EXDATE:{}\nRDATE:{}\n", t(at), t(at + 3_600));
    }
    body.push_str("END:VEVENT\n");
    // Changed occurrences: each adds a replaced start to the series' row.
    for i in 0..400 {
        let at = first + (2_000 + i) * 86_400;
        let _ = write!(
            body,
            "BEGIN:VEVENT\nUID:big\nRECURRENCE-ID:{}\nDTSTART:{}\nEND:VEVENT\n",
            t(at),
            t(at + 600)
        );
    }
    let r = rows(&cal(&body));
    assert!(r[0].data.len() <= MAX_ROW_DATA_BYTES, "{}", r[0].data.len());
    let ev = indexed(&r[0]);
    assert!(ev.rule_unsupported);
    assert!(ev.exdates.is_empty() && ev.rdates.is_empty());
}
