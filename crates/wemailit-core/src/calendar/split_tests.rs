use super::*;
use crate::calendar::edit::{apply, editor, Applied, RepeatFrequency, RepeatRule};
use crate::calendar::time::days_from_civil;

const NOW: i64 = 1_795_000_000; // 2026-11-18
const OWN: &str = "me@example.com";

fn at(y: i32, m: u32, d: u32, h: i64, min: i64) -> i64 {
    days_from_civil(y, m, d).unwrap() * DAY + h * 3600 + min * 60
}

fn item(event: &str, more: &str) -> Vec<u8> {
    let mut t = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\n");
    for part in [event, more] {
        for l in part.lines().map(str::trim).filter(|l| !l.is_empty()) {
            t.push_str(l);
            t.push_str("\r\n");
        }
    }
    t.push_str("END:VCALENDAR\r\n");
    t.into_bytes()
}

fn text(raw: &[u8]) -> String {
    String::from_utf8(raw.to_vec()).unwrap()
}

fn key(uid: &str) -> String {
    event_key(Some(uid), None)
}

const WEEKLY_BERLIN: &str = "BEGIN:VEVENT
UID:team-1
DTSTAMP:20261001T000000Z
SEQUENCE:2
SUMMARY:Team
DTSTART;TZID=Europe/Berlin:20261020T090000
DTEND;TZID=Europe/Berlin:20261020T100000
RRULE:FREQ=WEEKLY;BYDAY=TU
EXDATE;TZID=Europe/Berlin:20261027T090000,20261110T090000
END:VEVENT";

const OVERRIDES: &str = "BEGIN:VEVENT
UID:team-1
DTSTAMP:20261001T000000Z
RECURRENCE-ID;TZID=Europe/Berlin:20261124T090000
DTSTART;TZID=Europe/Berlin:20261124T113000
DTEND;TZID=Europe/Berlin:20261124T123000
SUMMARY:Team (later)
END:VEVENT
BEGIN:VEVENT
UID:team-1
DTSTAMP:20261001T000000Z
RECURRENCE-ID;TZID=Europe/Berlin:20261013T090000
DTSTART;TZID=Europe/Berlin:20261013T100000
DTEND;TZID=Europe/Berlin:20261013T110000
SUMMARY:Team (early)
END:VEVENT
BEGIN:VEVENT
UID:team-1
DTSTAMP:20261001T000000Z
RECURRENCE-ID;TZID=Europe/Berlin:20261117T090000
DTSTART;TZID=Europe/Berlin:20261117T080000
DTEND;TZID=Europe/Berlin:20261117T090000
SUMMARY:Team (moved)
END:VEVENT";

#[test]
fn a_zoned_series_ends_at_the_instant_across_a_change_of_the_clocks() {
    let raw = item(WEEKLY_BERLIN, OVERRIDES);
    // 3 November, 09:00 in Berlin: winter time (UTC+1); the series began in
    // summer time.
    let occ = at(2026, 11, 3, 9, 0);
    let s = split_series(&raw, &key("team-1"), occ, "new-1", NOW, OWN).unwrap();
    let old = text(&s.shortened);
    assert!(old.contains("RRULE:FREQ=WEEKLY;BYDAY=TU;UNTIL=20261103T075959Z\r\n"));
    // Exceptions before the split stay; from it on they go.
    assert!(old.contains("EXDATE;TZID=Europe/Berlin:20261027T090000\r\n"));
    assert!(!old.contains("20261110T090000"));
    assert!(old.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261013T090000"));
    assert!(!old.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261124T090000"));
    assert!(!old.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261117T090000"));
    assert!(old.contains("SEQUENCE:3\r\n"));
    assert!(!old.contains("new-1"));
    let new = text(&s.new_series);
    assert!(new.contains("DTSTART;TZID=Europe/Berlin:20261103T090000\r\n"));
    assert!(new.contains("DTEND;TZID=Europe/Berlin:20261103T100000\r\n"));
    assert!(new.contains("RRULE:FREQ=WEEKLY;BYDAY=TU\r\n"));
    assert!(new.contains("EXDATE;TZID=Europe/Berlin:20261110T090000\r\n"));
    assert!(!new.contains("20261027T090000"));
    assert!(new.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261124T090000"));
    assert!(new.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261117T090000"));
    assert!(!new.contains("20261013"));
    assert!(!new.contains("team-1"));
    assert_eq!(new.matches("UID:new-1\r\n").count(), 3);
    assert!(new.contains("SEQUENCE:0\r\n"));
    assert_eq!(s.new_key, key("new-1"));
    // The original now ends on 2 November; the new series is the rest.
    let e = editor(&s.shortened, &key("team-1"), OWN).unwrap();
    match e.fields.repeat {
        Repeat::Rule(r) => assert_eq!(r.until.as_deref(), Some("2026-11-02")),
        other => panic!("{other:?}"),
    }
    let n = editor(&s.new_series, &s.new_key, OWN).unwrap();
    assert_eq!(n.fields.start_date, "2026-11-03");
    assert_eq!(n.fields.start_time, "09:00");
    assert_eq!(still_holds(&s.shortened, &key("team-1"), occ), Some(false));
    assert_eq!(still_holds(&raw, &key("team-1"), occ), Some(true));
    assert_eq!(still_holds(&s.new_series, &s.new_key, occ), Some(true));
    // Both read as events.
    assert!(crate::calendar::event::index_rows(&s.shortened).is_ok());
    assert!(crate::calendar::event::index_rows(&s.new_series).is_ok());
}

#[test]
fn a_counted_series_shares_its_count() {
    let raw = item(
        "BEGIN:VEVENT
UID:walk
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
DTEND:20261201T083000
RRULE:FREQ=DAILY;COUNT=10
SUMMARY:Walk
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("walk"),
        at(2026, 12, 4, 8, 0),
        "walk-2",
        NOW,
        OWN,
    )
    .unwrap();
    let old = text(&s.shortened);
    assert!(old.contains("RRULE:FREQ=DAILY;COUNT=3\r\n"));
    let new = text(&s.new_series);
    assert!(new.contains("DTSTART:20261204T080000\r\n"));
    assert!(new.contains("DTEND:20261204T083000\r\n"));
    assert!(new.contains("RRULE:FREQ=DAILY;COUNT=7\r\n"));
    // A floating series ends with a floating UNTIL.
    let raw = item(
        "BEGIN:VEVENT
UID:walk
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
DTEND:20261201T083000
RRULE:FREQ=DAILY
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("walk"),
        at(2026, 12, 4, 8, 0),
        "walk-2",
        NOW,
        OWN,
    )
    .unwrap();
    assert!(text(&s.shortened).contains("RRULE:FREQ=DAILY;UNTIL=20261204T075959\r\n"));
    assert!(text(&s.new_series).contains("RRULE:FREQ=DAILY\r\n"));
}

#[test]
fn an_all_day_series_ends_the_day_before() {
    let raw = item(
        "BEGIN:VEVENT
UID:bins
DTSTAMP:20261101T000000Z
DTSTART;VALUE=DATE:20261201
DTEND;VALUE=DATE:20261202
RRULE:FREQ=WEEKLY;UNTIL=20270105
EXDATE;VALUE=DATE:20261208,20261222
SUMMARY:Bins
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("bins"),
        at(2026, 12, 15, 0, 0),
        "bins-2",
        NOW,
        OWN,
    )
    .unwrap();
    let old = text(&s.shortened);
    assert!(old.contains("RRULE:FREQ=WEEKLY;UNTIL=20261214\r\n"));
    assert!(old.contains("EXDATE;VALUE=DATE:20261208\r\n"));
    let new = text(&s.new_series);
    assert!(new.contains("DTSTART;VALUE=DATE:20261215\r\n"));
    assert!(new.contains("DTEND;VALUE=DATE:20261216\r\n"));
    assert!(new.contains("RRULE:FREQ=WEEKLY;UNTIL=20270105\r\n"));
    assert!(new.contains("EXDATE;VALUE=DATE:20261222\r\n"));
}

#[test]
fn a_utc_series_ends_in_utc() {
    let raw = item(
        "BEGIN:VEVENT
UID:call
DTSTAMP:20261101T000000Z
DTSTART:20261201T150000Z
DTEND:20261201T160000Z
RRULE:FREQ=WEEKLY
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("call"),
        at(2026, 12, 8, 15, 0),
        "call-2",
        NOW,
        OWN,
    )
    .unwrap();
    assert!(text(&s.shortened).contains("RRULE:FREQ=WEEKLY;UNTIL=20261208T145959Z\r\n"));
    assert!(text(&s.new_series).contains("DTSTART:20261208T150000Z\r\n"));
    assert!(text(&s.new_series).contains("DTEND:20261208T160000Z\r\n"));
}

#[test]
fn only_a_day_of_the_series_after_its_first_is_split() {
    let raw = item(WEEKLY_BERLIN, "");
    let k = key("team-1");
    let first = at(2026, 10, 20, 9, 0);
    let no = |occ: i64| split_series(&raw, &k, occ, "x", NOW, OWN).unwrap_err();
    assert_eq!(no(first), NotEditable::NotAnOccurrence);
    // A Wednesday, and a day left out.
    assert_eq!(no(at(2026, 11, 4, 9, 0)), NotEditable::NotAnOccurrence);
    assert_eq!(no(at(2026, 11, 10, 9, 0)), NotEditable::NotAnOccurrence);
    // Extra days: not split.
    let rdate = item(
        "BEGIN:VEVENT
UID:r
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
RRULE:FREQ=DAILY
RDATE:20261225T080000
END:VEVENT",
        "",
    );
    assert_eq!(
        split_series(&rdate, &key("r"), at(2026, 12, 3, 8, 0), "x", NOW, OWN).unwrap_err(),
        NotEditable::RuleUnsupported
    );
    // Someone else's meeting: not changed.
    let theirs = item(
        "BEGIN:VEVENT
UID:m
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
RRULE:FREQ=DAILY
ORGANIZER:mailto:boss@example.com
ATTENDEE:mailto:me@example.com
END:VEVENT",
        "",
    );
    assert_eq!(
        split_series(&theirs, &key("m"), at(2026, 12, 3, 8, 0), "x", NOW, OWN).unwrap_err(),
        NotEditable::Meeting
    );
}

#[test]
fn a_new_time_moves_the_new_series_exceptions_with_it() {
    let raw = item(WEEKLY_BERLIN, OVERRIDES);
    let occ = at(2026, 11, 3, 9, 0);
    let s = split_series(&raw, &key("team-1"), occ, "new-1", NOW, OWN).unwrap();
    let stored = editor(&s.new_series, &s.new_key, OWN).unwrap();
    let mut f = stored.fields.clone();
    f.start_time = "10:00".to_owned();
    f.end_time = "11:00".to_owned();
    let Applied::Changed(out) = apply(&s.new_series, &s.new_key, &stored, &f, NOW, OWN).unwrap()
    else {
        panic!("expected a change");
    };
    let t = text(&out);
    assert!(t.contains("DTSTART;TZID=Europe/Berlin:20261103T100000\r\n"));
    assert!(t.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261124T100000"));
    assert!(t.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261117T100000"));
    assert!(t.contains("EXDATE;TZID=Europe/Berlin:20261110T100000"));
}

#[test]
fn the_new_series_keeps_what_is_left_of_the_repeat() {
    let rule = |count: Option<u32>, interval: u32| {
        Repeat::Rule(RepeatRule {
            frequency: RepeatFrequency::Daily,
            interval,
            by_day: Vec::new(),
            by_month_day: Vec::new(),
            until: None,
            count,
        })
    };
    let base = EventFields {
        repeat: rule(Some(10), 1),
        ..EventFields::default()
    };
    let new = EventFields {
        repeat: rule(Some(7), 1),
        ..EventFields::default()
    };
    // Unchanged: the new series' own.
    let same = split_fields(&base, &base, &new);
    assert_eq!(same.repeat, rule(Some(7), 1));
    // Another interval, the same end: what is left.
    let f = EventFields {
        repeat: rule(Some(10), 2),
        summary: "Other".to_owned(),
        ..EventFields::default()
    };
    let out = split_fields(&base, &f, &new);
    assert_eq!(out.repeat, rule(Some(7), 2));
    assert_eq!(out.summary, "Other");
    // A new end: as asked.
    let f = EventFields {
        repeat: rule(Some(4), 1),
        ..EventFields::default()
    };
    assert_eq!(split_fields(&base, &f, &new).repeat, rule(Some(4), 1));
}

#[test]
fn a_day_changed_on_its_own_and_a_range_change_are_not_split_at() {
    // Review L1: 17 November is changed on its own.
    let raw = item(WEEKLY_BERLIN, OVERRIDES);
    let k = key("team-1");
    assert_eq!(
        split_series(&raw, &k, at(2026, 11, 17, 9, 0), "x", NOW, OWN).unwrap_err(),
        NotEditable::NotAnOccurrence
    );
    // Review L2: a change of "this and all after it" is not split.
    let range = OVERRIDES.replacen(
        "RECURRENCE-ID;TZID=Europe/Berlin:20261013T090000",
        "RECURRENCE-ID;RANGE=THISANDFUTURE;TZID=Europe/Berlin:20261013T090000",
        1,
    );
    let raw = item(WEEKLY_BERLIN, &range);
    assert_eq!(
        split_series(&raw, &k, at(2026, 11, 3, 9, 0), "x", NOW, OWN).unwrap_err(),
        NotEditable::RuleUnsupported
    );
}

#[test]
fn a_counted_series_with_a_day_left_out_counts_every_start() {
    // Review L9: COUNT counts the starts of the rule, days left out too.
    let raw = item(
        "BEGIN:VEVENT
UID:walk
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
DTEND:20261201T083000
RRULE:FREQ=DAILY;COUNT=10
EXDATE:20261202T080000
SUMMARY:Walk
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("walk"),
        at(2026, 12, 4, 8, 0),
        "walk-2",
        NOW,
        OWN,
    )
    .unwrap();
    let old = text(&s.shortened);
    assert!(old.contains("RRULE:FREQ=DAILY;COUNT=3\r\n"));
    assert!(old.contains("EXDATE:20261202T080000\r\n"));
    let new = text(&s.new_series);
    assert!(new.contains("RRULE:FREQ=DAILY;COUNT=7\r\n"));
    assert!(!new.contains("EXDATE"));
}

#[test]
fn the_new_series_leaves_out_other_programs_state() {
    // Review L3: what Thunderbird noted, and the reminders' identities.
    let raw = item(
        "BEGIN:VEVENT
UID:walk
DTSTAMP:20261101T000000Z
DTSTART:20261201T080000
DTEND:20261201T083000
RRULE:FREQ=DAILY
SUMMARY:Walk
X-MOZ-LASTACK:20261203T070000Z
X-MOZ-GENERATION:4
BEGIN:VALARM
UID:alarm-1
X-WR-ALARMUID:alarm-1
ACTION:DISPLAY
DESCRIPTION:Walk
TRIGGER:-PT15M
END:VALARM
END:VEVENT",
        "",
    );
    let s = split_series(
        &raw,
        &key("walk"),
        at(2026, 12, 4, 8, 0),
        "walk-2",
        NOW,
        OWN,
    )
    .unwrap();
    let new = text(&s.new_series);
    assert!(!new.contains("X-MOZ"), "{new}");
    assert!(!new.contains("alarm-1"), "{new}");
    assert!(new.contains("TRIGGER:-PT15M\r\n"));
    // The original keeps its own.
    let old = text(&s.shortened);
    assert!(old.contains("X-WR-ALARMUID:alarm-1\r\n"));
}
