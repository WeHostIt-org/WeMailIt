#![allow(clippy::assert_is_empty, clippy::many_single_char_names)] // tests: plain asserts, short names for the fixture's times

use std::fmt::Write as _;

use super::*;

const NOW: i64 = 1_795_000_000; // 2026-11-18

fn key(uid: &str) -> String {
    event_key(Some(uid), None)
}

fn fields(summary: &str) -> EventFields {
    EventFields {
        summary: summary.to_owned(),
        start_date: "2026-11-25".to_owned(),
        start_time: "10:00".to_owned(),
        end_date: "2026-11-25".to_owned(),
        end_time: "11:00".to_owned(),
        start_zone: Some("Europe/Berlin".to_owned()),
        end_zone: Some("Europe/Berlin".to_owned()),
        ..EventFields::default()
    }
}

fn text(raw: &[u8]) -> String {
    String::from_utf8(raw.to_vec()).unwrap()
}

fn changed(a: Applied) -> Vec<u8> {
    match a {
        Applied::Changed(b) => b,
        Applied::Unchanged => panic!("expected a change"),
    }
}

/// Every physical line at most 75 octets, CRLF ended.
fn folded_ok(raw: &[u8]) {
    let t = text(raw);
    for line in t.split("\r\n") {
        assert!(line.len() <= 75, "long line {line:?}");
        assert!(!line.contains('\n') && !line.contains('\r'));
    }
}

#[test]
fn new_zoned_event_reads_back() {
    let f = fields("Planning");
    assert!(check(None, &f).is_empty());
    let raw = new_event("abc-1", &f, NOW, "me@example.com");
    let t = text(&raw);
    assert!(t.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:"));
    assert!(t.contains("BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\n"));
    assert!(t.contains("DTSTART;TZID=Europe/Berlin:20261125T100000\r\n"));
    assert!(t.contains("DTEND;TZID=Europe/Berlin:20261125T110000\r\n"));
    assert!(t.contains("SEQUENCE:0\r\n"));
    assert!(t.contains("UID:abc-1\r\n"));
    folded_ok(&raw);
    let e = editor(&raw, &key("abc-1"), "me@example.com").unwrap();
    assert_eq!(e.fields, f.clone().normalized());
    assert_eq!(e.scope, EditScope::Single);
    assert_eq!(e.locked, vec!["calendar"]);
    // The index reads the same times.
    let rows = super::super::event::index_rows(&raw).unwrap();
    assert_eq!(rows.len(), 1);
}

#[test]
fn vtimezone_has_both_changes_with_rules() {
    let lines = vtimezone("Europe/Berlin", 2026).unwrap();
    let joined = lines.join("\n");
    assert!(joined.contains("BEGIN:DAYLIGHT"));
    assert!(joined.contains("BEGIN:STANDARD"));
    assert!(joined.contains("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU"));
    assert!(joined.contains("RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU"));
    assert!(joined.contains("TZOFFSETFROM:+0100"));
    assert!(joined.contains("TZOFFSETTO:+0200"));
    // A zone without changes: one fixed observance.
    let fixed = vtimezone("Asia/Tokyo", 2026).unwrap().join("\n");
    assert!(fixed.contains("TZOFFSETTO:+0900"));
    assert!(!fixed.contains("RRULE"));
}

#[test]
fn new_all_day_floating_and_utc_events() {
    let all_day = EventFields {
        all_day: true,
        start_date: "2026-12-24".to_owned(),
        end_date: "2026-12-26".to_owned(),
        summary: "Holidays".to_owned(),
        ..EventFields::default()
    }
    .normalized();
    assert!(check(None, &all_day).is_empty());
    let raw = new_event("d", &all_day, NOW, "me@example.com");
    let t = text(&raw);
    assert!(t.contains("DTSTART;VALUE=DATE:20261224\r\n"));
    // Exclusive end.
    assert!(t.contains("DTEND;VALUE=DATE:20261227\r\n"));
    assert!(!t.contains("VTIMEZONE"));
    assert_eq!(editor(&raw, &key("d"), "").unwrap().fields, all_day);

    let mut floating = fields("Floating");
    floating.start_zone = None;
    floating.end_zone = None;
    let raw = new_event("f", &floating, NOW, "me@example.com");
    assert!(text(&raw).contains("DTSTART:20261125T100000\r\n"));
    assert_eq!(editor(&raw, &key("f"), "").unwrap().fields, floating);

    let mut utc = fields("Utc");
    utc.start_zone = Some("UTC".to_owned());
    utc.end_zone = Some("UTC".to_owned());
    let raw = new_event("u", &utc, NOW, "me@example.com");
    assert!(text(&raw).contains("DTSTART:20261125T100000Z\r\n"));
    assert_eq!(editor(&raw, &key("u"), "").unwrap().fields, utc);
}

#[test]
fn hostile_values_are_refused_or_escaped() {
    for bad in [
        "a\r\nATTENDEE:x",
        "a\nb",
        "a\u{2028}b",
        "a\0b",
        "a\u{202E}b",
    ] {
        let f = fields(bad);
        let problems = check(None, &f);
        assert!(
            problems.iter().any(|p| p.code == "control_characters"),
            "{bad:?}"
        );
    }
    // Line breaks are allowed in the description only, escaped.
    let mut f = fields("Ok; fine, \\ yes");
    f.description = "one\ntwo\nEND:VEVENT".to_owned();
    assert!(check(None, &f).is_empty());
    let raw = new_event("h", &f, NOW, "me@example.com");
    let t = text(&raw);
    assert!(t.contains("SUMMARY:Ok\\; fine\\, \\\\ yes\r\n"));
    assert!(t.contains("DESCRIPTION:one\\ntwo\\nEND:VEVENT\r\n"));
    assert_eq!(t.matches("\r\nEND:VEVENT\r\n").count(), 1);
    // Even if one got past the check, it cannot start a line.
    let mut sneaky = fields("x\r\nATTENDEE:mailto:evil@example.com");
    sneaky.location = "y\u{2028}z".to_owned();
    let raw = new_event("s", &sneaky, NOW, "me@example.com");
    assert!(!text(&raw).contains("\r\nATTENDEE"));
    folded_ok(&raw);
}

#[test]
fn long_values_fold_on_character_boundaries() {
    let mut f = fields(&"ä€😀".repeat(60));
    f.description = "word ".repeat(400);
    let raw = new_event("long", &f, NOW, "me@example.com");
    folded_ok(&raw);
    let e = editor(&raw, &key("long"), "").unwrap();
    assert_eq!(e.fields.summary, f.summary);
    assert_eq!(e.fields.description, f.description);
}

#[test]
fn field_checks() {
    let mut f = fields("");
    f.end_time = "09:00".to_owned();
    let codes: Vec<&str> = check(None, &f).iter().map(|p| p.code).collect();
    assert!(codes.contains(&"required"));
    assert!(codes.contains(&"end_before_start"));
    let mut f = fields("x");
    f.start_zone = Some("Mars/Base".to_owned());
    assert!(check(None, &f).iter().any(|p| p.code == "time_zone"));
    let mut f = fields("x");
    f.start_date = "2026-02-30".to_owned();
    assert!(check(None, &f).iter().any(|p| p.code == "date"));
    let mut f = fields("x");
    f.reminder = Some(MAX_REMINDER_BEFORE + 1);
    assert!(check(None, &f).iter().any(|p| p.code == "reminder"));
    let mut f = fields("x");
    f.summary = "a".repeat(MAX_SUMMARY_CHARS + 1);
    assert!(check(None, &f).iter().any(|p| p.code == "too_long"));
    let mut f = fields("x");
    f.repeat = Repeat::Rule(RepeatRule {
        frequency: RepeatFrequency::Weekly,
        interval: 0,
        by_day: vec![],
        by_month_day: vec![],
        until: None,
        count: Some(5),
    });
    assert!(check(None, &f).iter().any(|p| p.code == "repeat"));
    let mut f = fields("x");
    f.repeat = Repeat::Kept;
    assert!(check(None, &f).iter().any(|p| p.code == "repeat"));
}

#[test]
fn clock_change_days_in_their_own_zone() {
    // 2026-03-29 02:30 does not exist in Berlin.
    let mut f = fields("Skip");
    f.start_date = "2026-03-29".to_owned();
    f.end_date = "2026-03-29".to_owned();
    f.start_time = "02:30".to_owned();
    f.end_time = "04:00".to_owned();
    assert!(check(None, &f).iter().any(|p| p.code == "skipped_time"));
    // 2026-10-25 02:30 happens twice: allowed, the first one is written.
    f.start_date = "2026-10-25".to_owned();
    f.end_date = "2026-10-25".to_owned();
    assert!(check(None, &f).is_empty());
    // In New York the Berlin night is fine.
    let mut ny = fields("NY");
    ny.start_zone = Some("America/New_York".to_owned());
    ny.end_zone = Some("America/New_York".to_owned());
    ny.start_date = "2026-03-29".to_owned();
    ny.end_date = "2026-03-29".to_owned();
    ny.start_time = "02:30".to_owned();
    assert!(check(None, &ny).is_empty());
    ny.start_date = "2026-03-08".to_owned();
    ny.end_date = "2026-03-08".to_owned();
    assert!(check(None, &ny).iter().any(|p| p.code == "skipped_time"));
    // An hour across the change is an hour of wall clock either side.
    let mut across = fields("Across");
    across.start_date = "2026-03-29".to_owned();
    across.end_date = "2026-03-29".to_owned();
    across.start_time = "01:30".to_owned();
    across.end_time = "03:30".to_owned();
    assert!(check(None, &across).is_empty());
}

const KEPT: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Inverse inc.//SOGo 5.0//EN\r\n\
X-WR-CALNAME:Odd\r\n\
BEGIN:VTIMEZONE\r\n\
TZID:Europe/Berlin\r\n\
X-LIC-LOCATION:Europe/Berlin\r\n\
BEGIN:DAYLIGHT\r\n\
TZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0200\r\n\
TZNAME:CEST\r\n\
DTSTART:19700329T020000\r\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\n\
END:DAYLIGHT\r\n\
BEGIN:STANDARD\r\n\
TZOFFSETFROM:+0200\r\n\
TZOFFSETTO:+0100\r\n\
TZNAME:CET\r\n\
DTSTART:19701025T030000\r\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\n\
END:STANDARD\r\n\
END:VTIMEZONE\r\n\
BEGIN:VEVENT\r\n\
UID:kept-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY;LANGUAGE=en:Old title\r\n\
X-SOGO-SEND-APPOINTMENT-NOTIFICATIONS:NO\r\n\
DTSTART;TZID=Europe/Berlin:20261125T100000\r\n\
DTEND;TZID=Europe/Berlin:20261125T110000\r\n\
CATEGORIES:Work,Odd\r\n\
X-UNKNOWN;X-PARAM=\"a:b\":some value that is long enough to be fol\r\n\
\x20ded by its writer\r\n\
CLASS:PRIVATE\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[test]
fn edit_keeps_everything_else_byte_for_byte() {
    let raw = KEPT.as_bytes();
    let k = key("kept-1");
    let e = editor(raw, &k, "").unwrap();
    assert_eq!(e.fields.summary, "Old title");
    let mut f = e.fields.clone();
    f.summary = "New title".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(apply(raw, &k, &e, &f, NOW, "").unwrap()));
    // The name and its parameter kept, the value changed.
    assert!(out.contains("SUMMARY;LANGUAGE=en:New title\r\n"));
    // Everything not edited is there as it was.
    for kept in [
        "X-WR-CALNAME:Odd\r\n",
        "X-LIC-LOCATION:Europe/Berlin\r\n",
        "X-SOGO-SEND-APPOINTMENT-NOTIFICATIONS:NO\r\n",
        "DTSTART;TZID=Europe/Berlin:20261125T100000\r\n",
        "CATEGORIES:Work,Odd\r\n",
        "X-UNKNOWN;X-PARAM=\"a:b\":some value that is long enough to be fol\r\n ded by its writer\r\n",
        "CLASS:PRIVATE\r\n",
    ] {
        assert!(out.contains(kept), "{kept}");
    }
    // Only the stamps were added or changed besides; a new title is not a
    // significant change (RFC 5546 2.1.4, CR 5): `SEQUENCE` stays.
    assert!(!out.contains("SEQUENCE:"));
    assert!(out.contains("LAST-MODIFIED:"));
    assert!(!out.contains("DTSTAMP:20260101T000000Z"));
    // The rest of the text before the event is identical.
    let head = KEPT.find("BEGIN:VEVENT").unwrap();
    assert_eq!(&out[..head], &KEPT[..head]);
    // No change: nothing written.
    assert_eq!(
        apply(raw, &k, &e, &e.fields, NOW, "").unwrap(),
        Applied::Unchanged
    );
    // A stale base is refused.
    let mut stale = e.clone();
    stale.fields.summary = "Something else".to_owned();
    assert!(apply(raw, &k, &stale, &f, NOW, "").is_err());
}

#[test]
fn moving_an_event_keeps_its_tzid_text_and_adds_a_zone_when_new() {
    let raw = KEPT.as_bytes();
    let k = key("kept-1");
    let e = editor(raw, &k, "").unwrap();
    let mut f = e.fields.clone();
    f.start_time = "12:00".to_owned();
    f.end_time = "13:30".to_owned();
    let out = text(&changed(apply(raw, &k, &e, &f, NOW, "").unwrap()));
    assert!(out.contains("DTSTART;TZID=Europe/Berlin:20261125T120000\r\n"));
    assert!(out.contains("DTEND;TZID=Europe/Berlin:20261125T133000\r\n"));
    assert_eq!(out.matches("BEGIN:VTIMEZONE").count(), 1);
    // To another zone: its VTIMEZONE is added.
    let mut g = e.fields.clone();
    g.start_zone = Some("America/New_York".to_owned());
    g.end_zone = Some("America/New_York".to_owned());
    let out = changed(apply(raw, &k, &e, &g, NOW, "").unwrap());
    let t = text(&out);
    assert!(t.contains("TZID:America/New_York\r\n"));
    assert!(t.contains("DTSTART;TZID=America/New_York:20261125T100000\r\n"));
    assert_eq!(editor(&out, &k, "").unwrap().fields, g);
}

#[test]
fn reminders_are_written_changed_and_removed() {
    let raw = KEPT.as_bytes();
    let k = key("kept-1");
    let e = editor(raw, &k, "").unwrap();
    assert_eq!(e.fields.reminder, None);
    let mut f = e.fields.clone();
    f.reminder = Some(15);
    let out = changed(apply(raw, &k, &e, &f, NOW, "").unwrap());
    assert!(text(&out).contains("BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n"));
    let e2 = editor(&out, &k, "").unwrap();
    assert_eq!(e2.fields.reminder, Some(15));
    let mut g = e2.fields.clone();
    g.reminder = Some(1440);
    let out2 = changed(apply(&out, &k, &e2, &g, NOW, "").unwrap());
    assert!(text(&out2).contains("TRIGGER:-P1D\r\n"));
    let e3 = editor(&out2, &k, "").unwrap();
    let mut h = e3.fields.clone();
    h.reminder = None;
    let out3 = changed(apply(&out2, &k, &e3, &h, NOW, "").unwrap());
    assert!(!text(&out3).contains("VALARM"));
    // Two alarms: the reminder is locked.
    let two = text(&out2).replace(
        "END:VALARM\r\n",
        "END:VALARM\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n",
    );
    let e4 = editor(two.as_bytes(), &k, "").unwrap();
    assert!(e4.locked.contains(&"reminder"));
    let mut i = e4.fields.clone();
    i.reminder = Some(30);
    assert!(check(Some(&e4), &i)
        .iter()
        .any(|p| p.code == "not_editable"));
}

#[test]
fn meetings_and_cancelled_events_are_refused() {
    let meeting = KEPT.replace(
        "CLASS:PRIVATE\r\n",
        "ORGANIZER:mailto:boss@example.com\r\nATTENDEE:mailto:me@example.com\r\n",
    );
    assert_eq!(
        editor(meeting.as_bytes(), &key("kept-1"), "me@example.com"),
        Err(NotEditable::Meeting)
    );
    // Round three: someone else's meeting is deleted whole (who is told is
    // the engine's choice), never edited.
    assert_eq!(deletable(meeting.as_bytes(), &key("kept-1")), Ok(()));
    let facts = meeting_of(meeting.as_bytes(), &key("kept-1"), "me@example.com").unwrap();
    assert!(facts.invited && !facts.organizer && !facts.client_replies);
    assert_eq!(facts.organizer_address.as_deref(), Some("boss@example.com"));
    assert_eq!(facts.answer.as_deref(), Some("NEEDS-ACTION"));
    // Attendees without an organizer: whose meeting is unknown, refused.
    let nobody = KEPT.replace("CLASS:PRIVATE\r\n", "ATTENDEE:mailto:a@example.com\r\n");
    assert_eq!(
        editor(nobody.as_bytes(), &key("kept-1"), "me@example.com"),
        Err(NotEditable::Meeting)
    );
    let own = KEPT.replace("CLASS:PRIVATE\r\n", "ORGANIZER:mailto:Me@Example.com\r\n");
    assert!(editor(own.as_bytes(), &key("kept-1"), "me@example.com").is_ok());
    // The account's own meeting is edited, its attendees read.
    let mine = KEPT.replace(
        "CLASS:PRIVATE\r\n",
        "ORGANIZER:mailto:me@example.com\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.com\r\n\
         ATTENDEE;CN=Ana;PARTSTAT=TENTATIVE:mailto:ana@example.com\r\n",
    );
    let e = editor(mine.as_bytes(), &key("kept-1"), "me@example.com").unwrap();
    assert_eq!(e.fields.attendees, vec!["ana@example.com".to_owned()]);
    assert!(!e.locked.contains(&"attendees"));
    let facts = meeting_of(mine.as_bytes(), &key("kept-1"), "me@example.com").unwrap();
    assert!(facts.organizer && !facts.invited);
    assert_eq!(facts.attendees, 1);
    let cancelled = KEPT.replace("CLASS:PRIVATE\r\n", "STATUS:CANCELLED\r\n");
    assert_eq!(
        editor(cancelled.as_bytes(), &key("kept-1"), ""),
        Err(NotEditable::Cancelled)
    );
}

#[test]
fn locked_fields_are_never_truncated() {
    let long = "x".repeat(MAX_SUMMARY_CHARS + 10);
    let raw = KEPT.replace("Old title", &long);
    let k = key("kept-1");
    let e = editor(raw.as_bytes(), &k, "").unwrap();
    assert!(e.locked.contains(&"summary"));
    // Other fields still change; the summary line stays as it was.
    let mut f = e.fields.clone();
    f.location = "Room 2".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(
        apply(raw.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(out.contains(&long));
    assert!(out.contains("LOCATION:Room 2\r\n"));
    let mut g = e.fields.clone();
    g.summary = "short".to_owned();
    assert!(check(Some(&e), &g).iter().any(|p| p.code == "not_editable"));
}

const SERIES: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:s-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Standup\r\n\
DTSTART;TZID=Europe/Berlin:20261019T090000\r\n\
DTEND;TZID=Europe/Berlin:20261019T091500\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\n\
EXDATE;TZID=Europe/Berlin:20261102T090000\r\n\
X-KEEP:yes\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:s-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000\r\n\
SUMMARY:Standup (late)\r\n\
DTSTART;TZID=Europe/Berlin:20261109T100000\r\n\
DTEND;TZID=Europe/Berlin:20261109T101500\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// Frame seconds (local wall clock) of a Berlin time.
fn local(day: &str, hm: &str) -> i64 {
    day_of(day).unwrap() * DAY + time_of(hm).unwrap()
}

#[test]
fn series_reads_with_its_changed_days() {
    let e = editor(SERIES.as_bytes(), &key("s-1"), "").unwrap();
    assert_eq!(e.scope, EditScope::Series);
    assert_eq!(e.changed_days, vec!["2026-11-09".to_owned()]);
    assert_eq!(e.removed_days, 1);
    assert_eq!(
        e.fields.repeat,
        Repeat::Rule(RepeatRule {
            frequency: RepeatFrequency::Weekly,
            interval: 1,
            by_day: vec!["MO".to_owned()],
            by_month_day: vec![],
            until: None,
            count: None,
        })
    );
}

#[test]
fn this_event_only_writes_a_changed_occurrence() {
    let k = key("s-1");
    // The occurrence of 2026-11-16 09:00 (across the October clock change
    // from the series' first day).
    let (raw, occ_key) =
        with_override(SERIES.as_bytes(), &k, local("2026-11-16", "09:00"), NOW).unwrap();
    let t = text(&raw);
    assert!(t.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261116T090000\r\n"));
    assert!(t.contains("DTSTART;TZID=Europe/Berlin:20261116T090000\r\n"));
    assert!(t.contains("DTEND;TZID=Europe/Berlin:20261116T091500\r\n"));
    // The copy has no rule; the series keeps its.
    assert_eq!(t.matches("RRULE:").count(), 1);
    assert_eq!(t.matches("X-KEEP:yes").count(), 2);
    let e = editor(&raw, &occ_key, "").unwrap();
    assert_eq!(e.scope, EditScope::Occurrence);
    assert!(e.locked.contains(&"repeat"));
    let mut f = e.fields.clone();
    f.summary = "Standup (moved)".to_owned();
    f.start_time = "11:00".to_owned();
    f.end_time = "11:15".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(apply(&raw, &occ_key, &e, &f, NOW, "").unwrap()));
    assert!(out.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261116T090000\r\n"));
    assert!(out.contains("DTSTART;TZID=Europe/Berlin:20261116T110000\r\n"));
    // The series itself untouched.
    let series_part = &out[..out.find("END:VEVENT").unwrap()];
    assert!(series_part.contains("SUMMARY:Standup\r\n"));
    // An occurrence already changed is not copied again.
    assert!(with_override(SERIES.as_bytes(), &k, local("2026-11-09", "09:00"), NOW).is_err());
}

#[test]
fn deleting_one_occurrence_adds_an_exdate_and_drops_its_copy() {
    let k = key("s-1");
    let out = text(
        &remove_occurrence(
            SERIES.as_bytes(),
            &k,
            Some(local("2026-11-23", "09:00")),
            NOW,
            "",
        )
        .unwrap(),
    );
    assert!(out.contains(
        "EXDATE;TZID=Europe/Berlin:20261102T090000\r\nEXDATE;TZID=Europe/Berlin:20261123T090000\r\n"
    ));
    // Deleting the changed occurrence: EXDATE of its original time, copy gone.
    let rid_key = {
        let rid = ical::content_line("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000").unwrap();
        event_key(Some("s-1"), Some(&rid))
    };
    let out = text(&remove_occurrence(SERIES.as_bytes(), &rid_key, None, NOW, "").unwrap());
    assert!(out.contains("EXDATE;TZID=Europe/Berlin:20261109T090000\r\n"));
    assert!(!out.contains("Standup (late)"));
    assert_eq!(out.matches("BEGIN:VEVENT").count(), 1);
}

#[test]
fn all_events_move_keeps_changed_days_attached() {
    let k = key("s-1");
    let e = editor(SERIES.as_bytes(), &k, "").unwrap();
    let mut f = e.fields.clone();
    f.start_time = "09:30".to_owned();
    f.end_time = "09:45".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(
        apply(SERIES.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(out.contains("DTSTART;TZID=Europe/Berlin:20261019T093000\r\n"));
    assert!(out.contains("EXDATE;TZID=Europe/Berlin:20261102T093000\r\n"));
    assert!(out.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261109T093000\r\n"));
    // The changed day keeps its own time.
    assert!(out.contains("DTSTART;TZID=Europe/Berlin:20261109T100000\r\n"));
    // Stopping the repeat with changed days is refused.
    let mut g = e.fields.clone();
    g.repeat = Repeat::None;
    assert!(check(Some(&e), &g)
        .iter()
        .any(|p| p.code == "series_exceptions"));
    // All Day with exceptions too.
    let mut h = e.fields.clone();
    h.all_day = true;
    h.end_date = h.start_date.clone();
    let h = h.normalized();
    assert!(check(Some(&e), &h)
        .iter()
        .any(|p| p.code == "series_exceptions"));
}

#[test]
fn rules_made_elsewhere_are_kept() {
    let odd = SERIES.replace(
        "RRULE:FREQ=WEEKLY;BYDAY=MO",
        "RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1",
    );
    let k = key("s-1");
    let e = editor(odd.as_bytes(), &k, "").unwrap();
    assert_eq!(e.fields.repeat, Repeat::Kept);
    let mut f = e.fields.clone();
    f.summary = "Renamed".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(
        apply(odd.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(out.contains("RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1\r\n"));
    // A rule written by the editor, with an end date in the zone.
    let mut g = e.fields.clone();
    g.repeat = Repeat::Rule(RepeatRule {
        frequency: RepeatFrequency::Daily,
        interval: 2,
        by_day: vec![],
        by_month_day: vec![],
        until: Some("2026-12-31".to_owned()),
        count: None,
    });
    let out = text(&changed(
        apply(odd.as_bytes(), &k, &e, &g, NOW, "").unwrap(),
    ));
    // 23:59:59 Berlin (UTC+1) on the last day.
    assert!(out.contains("RRULE:FREQ=DAILY;INTERVAL=2;UNTIL=20261231T225959Z\r\n"));
    let back = editor(out.as_bytes(), &k, "").unwrap();
    assert_eq!(back.fields.repeat, g.repeat);
}

#[test]
fn whole_item_delete_needs_one_uid() {
    assert!(deletable(SERIES.as_bytes(), &key("s-1")).is_ok());
    let two = SERIES.replace(
        "END:VCALENDAR",
        "BEGIN:VEVENT\r\nUID:other\r\nDTSTART:20261101T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR",
    );
    assert!(deletable(two.as_bytes(), &key("s-1")).is_err());
}

#[test]
fn broken_and_huge_items_are_not_changed() {
    assert_eq!(
        editor(b"not a calendar", "k", ""),
        Err(NotEditable::Unreadable)
    );
    assert_eq!(
        editor(
            b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VCALENDAR\r\n",
            "k",
            ""
        ),
        Err(NotEditable::Unreadable)
    );
    let mut huge = String::from("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:h\r\n");
    for _ in 0..MAX_EDIT_LINES {
        huge.push_str("X-A:b\r\n");
    }
    huge.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    assert_eq!(
        editor(huge.as_bytes(), &key("h"), ""),
        Err(NotEditable::TooLarge)
    );
    // Not UTF-8.
    assert_eq!(
        editor(b"BEGIN:VCALENDAR\r\n\xff\r\nEND:VCALENDAR\r\n", "k", ""),
        Err(NotEditable::Unreadable)
    );
}

#[test]
fn lf_only_items_stay_lf() {
    let lf = KEPT.replace("\r\n", "\n");
    let k = key("kept-1");
    let e = editor(lf.as_bytes(), &k, "").unwrap();
    let mut f = e.fields.clone();
    f.summary = "Lf".to_owned();
    let out = text(&changed(apply(lf.as_bytes(), &k, &e, &f, NOW, "").unwrap()));
    assert!(!out.contains('\r'));
    assert!(out.contains("SUMMARY;LANGUAGE=en:Lf\n"));
}

/// A timed series with a rule made elsewhere ending on 2027-01-01 (09:00
/// Berlin is 08:00Z), no exceptions.
const KEPT_RULE: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:k-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Last weekday\r\n\
DTSTART;TZID=Europe/Berlin:20261019T090000\r\n\
DTEND;TZID=Europe/Berlin:20261019T091500\r\n\
RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1;UNTIL=20270101T080000Z\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[test]
fn date_exceptions_move_by_the_start_day() {
    // A timed series whose left-out day is written as a date.
    let dated = SERIES.replace(
        "EXDATE;TZID=Europe/Berlin:20261102T090000",
        "EXDATE;VALUE=DATE:20261102",
    );
    let k = key("s-1");
    let e = editor(dated.as_bytes(), &k, "").unwrap();
    let moved = |start: (&str, &str), end: (&str, &str)| {
        let mut f = e.fields.clone();
        f.start_date = start.0.to_owned();
        f.start_time = start.1.to_owned();
        f.end_date = end.0.to_owned();
        f.end_time = end.1.to_owned();
        assert!(check(Some(&e), &f).is_empty(), "{f:?}");
        text(&changed(
            apply(dated.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
        ))
    };
    // One hour earlier and one hour later: the same day.
    let earlier = moved(("2026-10-19", "08:00"), ("2026-10-19", "08:15"));
    assert!(
        earlier.contains("EXDATE;VALUE=DATE:20261102\r\n"),
        "{earlier}"
    );
    let later = moved(("2026-10-19", "10:00"), ("2026-10-19", "10:15"));
    assert!(later.contains("EXDATE;VALUE=DATE:20261102\r\n"), "{later}");
    // Across midnight: the next day.
    let late = dated
        .replace("20261019T090000", "20261019T233000")
        .replace("20261019T091500", "20261019T234500");
    let e = editor(late.as_bytes(), &k, "").unwrap();
    let mut f = e.fields.clone();
    f.start_date = "2026-10-20".to_owned();
    f.start_time = "00:30".to_owned();
    f.end_date = "2026-10-20".to_owned();
    f.end_time = "00:45".to_owned();
    let out = text(&changed(
        apply(late.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(out.contains("EXDATE;VALUE=DATE:20261103\r\n"), "{out}");
    // An hour earlier from 23:30: still that day.
    let mut g = e.fields.clone();
    g.start_time = "22:30".to_owned();
    g.end_time = "22:45".to_owned();
    let out = text(&changed(
        apply(late.as_bytes(), &k, &e, &g, NOW, "").unwrap(),
    ));
    assert!(out.contains("EXDATE;VALUE=DATE:20261102\r\n"), "{out}");
}

#[test]
fn a_kept_rule_end_moves_with_the_start_in_the_right_form() {
    let k = key("k-1");
    let e = editor(KEPT_RULE.as_bytes(), &k, "").unwrap();
    assert_eq!(e.fields.repeat, Repeat::Kept);
    assert!(!e.locked.contains(&"start"));
    // Later in the day: the last day is kept (23:59:59 Berlin, UTC+1).
    let mut f = e.fields.clone();
    f.start_time = "10:00".to_owned();
    f.end_time = "10:15".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(
        apply(KEPT_RULE.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(
        out.contains("RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1;UNTIL=20270101T225959Z\r\n"),
        "{out}"
    );
    // A day later: the end a day later too.
    let mut g = e.fields.clone();
    g.start_date = "2026-10-20".to_owned();
    g.end_date = "2026-10-20".to_owned();
    let out = text(&changed(
        apply(KEPT_RULE.as_bytes(), &k, &e, &g, NOW, "").unwrap(),
    ));
    assert!(out.contains(";UNTIL=20270102T225959Z\r\n"), "{out}");
    // All Day: a DATE end, as RFC 5545 asks of a DATE start.
    let mut h = e.fields.clone();
    h.all_day = true;
    h.end_date = h.start_date.clone();
    let h = h.normalized();
    assert!(check(Some(&e), &h).is_empty());
    let out = text(&changed(
        apply(KEPT_RULE.as_bytes(), &k, &e, &h, NOW, "").unwrap(),
    ));
    assert!(out.contains("DTSTART;VALUE=DATE:20261019\r\n"), "{out}");
    assert!(
        out.contains("RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1;UNTIL=20270101\r\n"),
        "{out}"
    );
    // The changed item reads back.
    assert!(editor(out.as_bytes(), &k, "").is_ok());
    // A rule with times of its own, or an end WeMailIt cannot read: the
    // times stay as they are.
    for rule in [
        "RRULE:FREQ=DAILY;BYHOUR=9,15;UNTIL=20270101T080000Z",
        "RRULE:FREQ=HOURLY;INTERVAL=6",
        "RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1;UNTIL=soon",
    ] {
        let odd = KEPT_RULE.replace(
            "RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=-1;UNTIL=20270101T080000Z",
            rule,
        );
        let e = editor(odd.as_bytes(), &k, "").unwrap();
        for field in ["start", "end", "allDay"] {
            assert!(e.locked.contains(&field), "{rule}: {field}");
        }
        let mut f = e.fields.clone();
        f.start_time = "10:00".to_owned();
        assert!(check(Some(&e), &f).iter().any(|p| p.code == "not_editable"));
        // Other fields still change.
        let mut g = e.fields.clone();
        g.summary = "Renamed".to_owned();
        assert!(check(Some(&e), &g).is_empty());
        assert!(text(&changed(
            apply(odd.as_bytes(), &k, &e, &g, NOW, "").unwrap()
        ))
        .contains(rule));
    }
}

#[test]
fn an_until_at_utc_midnight_ends_the_day_before() {
    // 2026-11-30 00:00Z is 01:00 Berlin, before the 09:00 start: the last
    // Monday is 2026-11-23.
    let raw = SERIES.replace(
        "RRULE:FREQ=WEEKLY;BYDAY=MO",
        "RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261130T000000Z",
    );
    let e = editor(raw.as_bytes(), &key("s-1"), "").unwrap();
    let Repeat::Rule(rule) = &e.fields.repeat else {
        panic!("{:?}", e.fields.repeat);
    };
    assert_eq!(rule.until.as_deref(), Some("2026-11-29"));
    // At 09:00 Berlin (08:00Z) or later that day, the day itself.
    let raw = SERIES.replace(
        "RRULE:FREQ=WEEKLY;BYDAY=MO",
        "RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261130T080000Z",
    );
    let e = editor(raw.as_bytes(), &key("s-1"), "").unwrap();
    let Repeat::Rule(rule) = &e.fields.repeat else {
        panic!("{:?}", e.fields.repeat);
    };
    assert_eq!(rule.until.as_deref(), Some("2026-11-30"));
}

#[test]
fn only_changed_fields_are_checked() {
    // Made elsewhere: no title, no end.
    let raw = KEPT
        .replace("SUMMARY;LANGUAGE=en:Old title\r\n", "")
        .replace("DTEND;TZID=Europe/Berlin:20261125T110000\r\n", "");
    let k = key("kept-1");
    let e = editor(raw.as_bytes(), &k, "").unwrap();
    assert_eq!(e.fields.summary, "");
    let mut f = e.fields.clone();
    f.location = "Room 2".to_owned();
    assert!(check(Some(&e), &f).is_empty(), "{:?}", check(Some(&e), &f));
    let out = text(&changed(
        apply(raw.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    assert!(out.contains("LOCATION:Room 2\r\n"));
    // Still no end: the times were not changed.
    assert!(!out.contains("DTEND"), "{out}");
    assert!(!out.contains("SUMMARY"), "{out}");
    // Changing the title to empty is still refused.
    let mut g = fields("x");
    g.summary = " ".to_owned();
    assert!(check(None, &g).iter().any(|p| p.code == "required"));
}

#[test]
fn signed_numbers_are_not_dates_or_times() {
    assert_eq!(day_of("+026-11-25"), None);
    assert_eq!(day_of("2026-+1-25"), None);
    assert_eq!(day_of("2026-11-+5"), None);
    assert_eq!(time_of("+9:30"), None);
    assert_eq!(time_of("09:+5"), None);
    assert_eq!(time_of("-1:00"), None);
    let mut f = fields("x");
    f.start_time = "+9:30".to_owned();
    assert!(check(None, &f).iter().any(|p| p.code == "time"));
}

#[test]
fn tzid_text_is_written_safely() {
    assert_eq!(tzid_param("Europe/Berlin"), "Europe/Berlin");
    assert_eq!(tzid_param("Zone;X-A=b"), "\"Zone;X-A=b\"");
    assert_eq!(
        Form::Zoned("a:b".to_owned()).write("DTSTART", local("2026-11-25", "10:00")),
        "DTSTART;TZID=\"a:b\":20261125T100000"
    );
    assert_eq!(
        Form::Zoned("a,b".to_owned()).write_list("EXDATE", &[local("2026-11-25", "10:00")]),
        "EXDATE;TZID=\"a,b\":20261125T100000"
    );
    assert!(tzid_writable("Europe/Berlin"));
    assert!(!tzid_writable("a\"b"));
    assert!(!tzid_writable("a\u{7f}b"));
    assert!(!tzid_writable(""));
}

#[test]
fn a_blank_line_before_a_folded_line_is_not_changed() {
    // The index would join the folded line to the line before the blank
    // one; this reader would not. Neither guesses: it is not changed.
    let odd = KEPT.replace("CLASS:PRIVATE\r\n", "CLASS:PRIVATE\r\n\r\n X-MORE\r\n");
    assert_eq!(
        editor(odd.as_bytes(), &key("kept-1"), ""),
        Err(NotEditable::Unreadable)
    );
    // A blank line alone is fine.
    let blank = KEPT.replace("CLASS:PRIVATE\r\n", "CLASS:PRIVATE\r\n\r\n");
    assert!(editor(blank.as_bytes(), &key("kept-1"), "").is_ok());
}

#[test]
fn new_properties_go_before_the_reminder() {
    let reminded = KEPT.replace(
        "CLASS:PRIVATE\r\n",
        "CLASS:PRIVATE\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n",
    );
    let k = key("kept-1");
    let e = editor(reminded.as_bytes(), &k, "").unwrap();
    let mut f = e.fields.clone();
    f.location = "Room 9".to_owned();
    f.free = true;
    let out = text(&changed(
        apply(reminded.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    let alarm = out.find("BEGIN:VALARM").unwrap();
    for name in ["LOCATION:Room 9", "TRANSP:", "SEQUENCE:", "LAST-MODIFIED:"] {
        let at = out
            .find(name)
            .unwrap_or_else(|| panic!("{name} missing: {out}"));
        assert!(at < alarm, "{name} after the VALARM: {out}");
    }
    // A new reminder after the properties.
    let mut g = editor(KEPT.as_bytes(), &k, "").unwrap().fields;
    g.reminder = Some(10);
    let e = editor(KEPT.as_bytes(), &k, "").unwrap();
    let out = text(&changed(
        apply(KEPT.as_bytes(), &k, &e, &g, NOW, "").unwrap(),
    ));
    assert!(out.find("LAST-MODIFIED:").unwrap() < out.find("BEGIN:VALARM").unwrap());
    assert!(
        !out.contains("SEQUENCE:"),
        "a reminder is no significant change"
    );
}

#[test]
fn zones_without_a_yearly_rule_have_every_change() {
    // Casablanca's changes move with Ramadan each year.
    let lines = vtimezone("Africa/Casablanca", 2026).unwrap();
    let joined = lines.join("\n");
    assert!(!joined.contains("RRULE"), "{joined}");
    assert!(joined.contains("DTSTART:19700101T000000"));
    let observances =
        joined.matches("BEGIN:STANDARD").count() + joined.matches("BEGIN:DAYLIGHT").count();
    // The offset before, and every change from 2025 on (the zone's data
    // decides how many).
    assert!(observances >= 5, "{observances}: {joined}");
    assert!(joined.contains("DTSTART:2025") && joined.contains("DTSTART:2026"));
    assert_eq!(
        joined.matches("BEGIN:").count(),
        joined.matches("END:").count()
    );
    // A new event there reads back with its zone.
    let mut f = fields("Casablanca");
    f.start_zone = Some("Africa/Casablanca".to_owned());
    f.end_zone = Some("Africa/Casablanca".to_owned());
    let raw = new_event("c-1", &f, NOW, "me@example.com");
    assert_eq!(editor(&raw, &key("c-1"), "").unwrap().fields, f);
    // Berlin keeps its two rules.
    assert!(vtimezone("Europe/Berlin", 2027)
        .unwrap()
        .join("\n")
        .contains("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU"));
}

#[test]
fn a_changed_day_becomes_an_event_of_its_own_for_recently_deleted() {
    let rid_key = {
        let rid = ical::content_line("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000").unwrap();
        event_key(Some("s-1"), Some(&rid))
    };
    let raw = SERIES.replace(
        "DTEND;TZID=Europe/Berlin:20261109T101500\r\n",
        "DTEND;TZID=Europe/Berlin:20261109T101500\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\n\
         TRIGGER:-PT5M\r\nEND:VALARM\r\n",
    );
    let out = text(&detached_occurrence(raw.as_bytes(), &rid_key, "copy-1", NOW).unwrap());
    assert!(out.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:"));
    assert!(out.ends_with("END:VCALENDAR\r\n"));
    assert_eq!(out.matches("BEGIN:VEVENT").count(), 1);
    assert!(out.contains("UID:copy-1\r\n"));
    assert!(!out.contains("UID:s-1"));
    assert!(out.contains("SUMMARY:Standup (late)\r\n"));
    assert!(out.contains("DTSTART;TZID=Europe/Berlin:20261109T100000\r\n"));
    assert!(out.contains("TRIGGER:-PT5M\r\n"));
    for gone in ["RECURRENCE-ID", "RRULE", "EXDATE", "DTSTAMP:20260101"] {
        assert!(!out.contains(gone), "{gone}: {out}");
    }
    let e = editor(out.as_bytes(), &key("copy-1"), "").unwrap();
    assert_eq!(e.scope, EditScope::Single);
    assert_eq!(e.fields.summary, "Standup (late)");
    assert_eq!(e.fields.reminder, Some(5));
    // The series itself is not a changed day.
    assert_eq!(
        detached_occurrence(SERIES.as_bytes(), &key("s-1"), "copy-2", NOW),
        Err(NotEditable::NotAnOccurrence)
    );
}

#[test]
fn a_changed_day_stored_alone_never_gets_a_rule() {
    // One day of someone's series, without the series.
    let alone = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\n\
                 UID:alone-1\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID:20261110T090000Z\r\n\
                 SUMMARY:Alone\r\nDTSTART:20261110T100000Z\r\nDTEND:20261110T110000Z\r\n\
                 END:VEVENT\r\nEND:VCALENDAR\r\n";
    let k = {
        let rid = ical::content_line("RECURRENCE-ID:20261110T090000Z").unwrap();
        event_key(Some("alone-1"), Some(&rid))
    };
    let e = editor(alone.as_bytes(), &k, "").unwrap();
    assert_eq!(e.scope, EditScope::Single);
    assert!(e.locked.contains(&"repeat"), "{e:?}");
    assert_eq!(e.fields.repeat, Repeat::None);
    let mut weekly = e.fields.clone();
    weekly.repeat = Repeat::Rule(RepeatRule {
        frequency: RepeatFrequency::Weekly,
        interval: 1,
        by_day: vec![],
        by_month_day: vec![],
        until: None,
        count: None,
    });
    assert!(
        check(Some(&e), &weekly)
            .iter()
            .any(|p| p.field == "repeat" && p.code == "not_editable"),
        "{:?}",
        check(Some(&e), &weekly)
    );
    // Even unchecked, no rule is written into it.
    assert!(matches!(
        apply(alone.as_bytes(), &k, &e, &weekly, NOW, ""),
        Err(NotEditable::NotAnOccurrence)
    ));
    // Its other fields still change, without a rule.
    let mut renamed = e.fields.clone();
    renamed.summary = "Alone (renamed)".to_owned();
    assert!(check(Some(&e), &renamed).is_empty());
    let out = text(&changed(
        apply(alone.as_bytes(), &k, &e, &renamed, NOW, "").unwrap(),
    ));
    assert!(out.contains("SUMMARY:Alone (renamed)\r\n"));
    assert!(out.contains("RECURRENCE-ID:20261110T090000Z\r\n"));
    assert!(!out.contains("RRULE"), "{out}");
}

#[test]
fn a_date_recurrence_id_of_a_timed_series_moves_as_a_day() {
    let dated = SERIES.replace(
        "RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000",
        "RECURRENCE-ID;VALUE=DATE:20261109",
    );
    let k = key("s-1");
    let e = editor(dated.as_bytes(), &k, "").unwrap();
    let mut f = e.fields.clone();
    f.start_time = "08:00".to_owned();
    f.end_time = "08:15".to_owned();
    assert!(check(Some(&e), &f).is_empty());
    let out = text(&changed(
        apply(dated.as_bytes(), &k, &e, &f, NOW, "").unwrap(),
    ));
    // An hour earlier: the same day, still a day.
    assert!(
        out.contains("RECURRENCE-ID;VALUE=DATE:20261109\r\n"),
        "{out}"
    );
    assert!(!out.contains("RECURRENCE-ID;TZID"), "{out}");
    // Across midnight: the next day.
    let late = dated
        .replace("20261019T090000", "20261019T233000")
        .replace("20261019T091500", "20261019T234500");
    let e = editor(late.as_bytes(), &k, "").unwrap();
    let mut g = e.fields.clone();
    g.start_date = "2026-10-20".to_owned();
    g.start_time = "00:30".to_owned();
    g.end_date = "2026-10-20".to_owned();
    g.end_time = "00:45".to_owned();
    let out = text(&changed(
        apply(late.as_bytes(), &k, &e, &g, NOW, "").unwrap(),
    ));
    assert!(
        out.contains("RECURRENCE-ID;VALUE=DATE:20261110\r\n"),
        "{out}"
    );
}

#[test]
fn copies_and_new_changed_days_always_have_a_dtstamp() {
    let stamp = format!("DTSTAMP:{}\r\n", crate::dav::xml::ical_utc(NOW));
    // A lax item: no DTSTAMP in the series or its changed day.
    let bare = SERIES.replace("DTSTAMP:20260101T000000Z\r\n", "");
    let rid_key = {
        let rid = ical::content_line("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000").unwrap();
        event_key(Some("s-1"), Some(&rid))
    };
    let copy = text(&detached_occurrence(bare.as_bytes(), &rid_key, "copy-1", NOW).unwrap());
    assert!(copy.contains(&format!("UID:copy-1\r\n{stamp}")), "{copy}");
    assert_eq!(copy.matches("DTSTAMP:").count(), 1);
    // Without a UID line either: both right after BEGIN:VEVENT.
    let no_uid = SERIES.replacen("UID:s-1\r\nDTSTAMP:20260101T000000Z\r\n", "", 2);
    let no_uid_key = {
        let rid = ical::content_line("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000").unwrap();
        event_key(None, Some(&rid))
    };
    if let Ok(copy) = detached_occurrence(no_uid.as_bytes(), &no_uid_key, "copy-2", NOW) {
        let copy = text(&copy);
        assert!(
            copy.contains(&format!("BEGIN:VEVENT\r\nUID:copy-2\r\n{stamp}")),
            "{copy}"
        );
    }
    // A new changed day of a series without DTSTAMP gets one.
    let (raw, occ_key) = with_override(
        bare.as_bytes(),
        &key("s-1"),
        local("2026-11-16", "09:00"),
        NOW,
    )
    .unwrap();
    let t = text(&raw);
    assert_eq!(t.matches("DTSTAMP:").count(), 1, "{t}");
    assert!(t.contains(&format!(
        "RECURRENCE-ID;TZID=Europe/Berlin:20261116T090000\r\n{stamp}"
    )));
    assert!(editor(&raw, &occ_key, "").is_ok());
}

#[test]
fn a_new_meeting_names_the_account_as_organizer_and_asks_everyone() {
    let mut f = fields("Design Review");
    f.attendees = vec!["ana@example.com".to_owned(), "bo@example.org".to_owned()];
    assert!(check_attendees(None, &f, "me@example.com").is_empty());
    let raw = new_event("m-1", &f, NOW, "me@example.com");
    let t = text(&raw).replace("\r\n ", "");
    assert!(t.contains("ORGANIZER:mailto:me@example.com\r\n"));
    assert!(t.contains(
        "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:ana@example.com\r\n"
    ));
    folded_ok(&raw);
    let e = editor(&raw, &key("m-1"), "me@example.com").unwrap();
    assert_eq!(e.fields.attendees, f.attendees);
    // Without attendees no organizer is written (not a meeting).
    let plain = text(&new_event("p-1", &fields("Alone"), NOW, "me@example.com"));
    assert!(!plain.contains("ORGANIZER"));
}

#[test]
fn attendee_checks() {
    let mut f = fields("x");
    f.attendees = vec![
        "not an address".to_owned(),
        "ana@example.com".to_owned(),
        "ANA@example.com".to_owned(),
        "me@example.com".to_owned(),
        "evil\u{202e}@example.com".to_owned(),
        "a@b".to_owned(),
    ];
    let codes: Vec<&str> = check_attendees(None, &f, "Me@Example.com")
        .iter()
        .map(|p| p.code)
        .collect();
    assert_eq!(
        codes,
        vec![
            "invalid_address",
            "duplicate",
            "own_address",
            "invalid_address",
            "invalid_address"
        ]
    );
    f.attendees = (0..=crate::calendar::MAX_ATTENDEES)
        .map(|n| format!("p{n}@example.com"))
        .collect();
    assert_eq!(
        check_attendees(None, &f, "me@example.com")[0].code,
        "too_many"
    );
}

#[test]
fn changing_attendees_writes_only_their_lines_and_moving_asks_again() {
    let mut f = fields("Review");
    f.attendees = vec!["ana@example.com".to_owned(), "bo@example.com".to_owned()];
    let raw = new_event("m-2", &f, NOW, "me@example.com");
    // Ana accepted meanwhile; an unknown parameter is kept.
    let raw = text(&raw)
        .replace("\r\n ", "")
        .replace(
            "PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:ana@example.com",
            "PARTSTAT=ACCEPTED;X-KEEP=1:mailto:ana@example.com",
        )
        .into_bytes();
    let k = key("m-2");
    let e = editor(&raw, &k, "me@example.com").unwrap();
    // Bo removed, Cy added: Ana's line is kept as it is.
    let mut g = e.fields.clone();
    g.attendees = vec!["ana@example.com".to_owned(), "cy@example.com".to_owned()];
    let out = text(&changed(
        apply(&raw, &k, &e, &g, NOW, "me@example.com").unwrap(),
    ))
    .replace("\r\n ", "");
    assert!(out.contains("PARTSTAT=ACCEPTED;X-KEEP=1:mailto:ana@example.com"));
    assert!(!out.contains("bo@example.com"));
    assert!(out.contains("RSVP=TRUE:mailto:cy@example.com"));
    // Moved: everyone kept is asked again, other parameters kept.
    let e2 = editor(out.as_bytes(), &k, "me@example.com").unwrap();
    let mut h = e2.fields.clone();
    h.start_time = "12:00".to_owned();
    h.end_time = "13:00".to_owned();
    let moved_raw = changed(apply(out.as_bytes(), &k, &e2, &h, NOW, "me@example.com").unwrap());
    folded_ok(&moved_raw);
    let moved = text(&moved_raw).replace("\r\n ", "");
    let ana = moved
        .lines()
        .find(|l| l.contains("ana@example.com"))
        .unwrap();
    assert!(ana.contains("PARTSTAT=NEEDS-ACTION") && ana.contains("RSVP=TRUE"));
    assert!(ana.contains("X-KEEP=1"));
}

#[test]
fn attendees_made_elsewhere_that_cannot_be_written_are_locked() {
    let odd = KEPT.replace(
        "CLASS:PRIVATE\r\n",
        "ORGANIZER:mailto:me@example.com\r\nATTENDEE:urn:uuid:room-4\r\n",
    );
    let e = editor(odd.as_bytes(), &key("kept-1"), "me@example.com").unwrap();
    assert!(e.locked.contains(&"attendees"));
    let mut f = e.fields.clone();
    f.attendees.push("new@example.com".to_owned());
    assert_eq!(
        check_attendees(Some(&e), &f, "me@example.com")[0].code,
        "not_editable"
    );
}

#[test]
fn sequence_goes_up_only_for_significant_changes() {
    // CR 5: the time, the repeat and the place are significant.
    let raw = KEPT.as_bytes();
    let k = key("kept-1");
    let e = editor(raw, &k, "").unwrap();
    let mut moved = e.fields.clone();
    moved.start_time = "11:00".into();
    moved.end_time = "12:00".into();
    let out = text(&changed(apply(raw, &k, &e, &moved, NOW, "").unwrap()));
    assert!(out.contains("SEQUENCE:1\r\n"));
    let mut placed = e.fields.clone();
    placed.location = "Room 2".into();
    let out = text(&changed(apply(raw, &k, &e, &placed, NOW, "").unwrap()));
    assert!(out.contains("SEQUENCE:1\r\n"));
    assert!(sends_updates(&e.fields, &moved));
    assert!(sends_updates(&e.fields, &placed));
    let mut titled = e.fields.clone();
    titled.summary = "x".into();
    assert!(!sends_updates(&e.fields, &titled));
}

/// A meeting organized by `me@example.org` with `n` attendees, a weekly
/// series with one changed day carrying its own attendee list.
fn big_meeting(n: usize) -> String {
    let mut people = String::new();
    for i in 0..n {
        let _ = write!(
            people,
            "ATTENDEE;PARTSTAT=ACCEPTED:mailto:p{i}@example.org\r\n"
        );
    }
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:big-1\r\n\
         DTSTAMP:20260101T000000Z\r\nSUMMARY:All Hands\r\nDTSTART:20261125T100000Z\r\n\
         DTEND:20261125T110000Z\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\n\
         ORGANIZER:mailto:me@example.org\r\n{people}END:VEVENT\r\nBEGIN:VEVENT\r\nUID:big-1\r\n\
         DTSTAMP:20260101T000000Z\r\nRECURRENCE-ID:20261202T100000Z\r\nSUMMARY:All Hands\r\n\
         DTSTART:20261202T120000Z\r\nDTEND:20261202T130000Z\r\n\
         ORGANIZER:mailto:me@example.org\r\n{people}END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

#[test]
fn moving_a_big_meeting_keeps_every_attendee() {
    // Sec 5: past 100 people the list is locked, and moving the meeting
    // removes nobody (each is only asked again).
    let raw = big_meeting(150);
    let k = key("big-1");
    let e = editor(raw.as_bytes(), &k, "me@example.org").unwrap();
    assert!(e.locked.contains(&"attendees"));
    let mut f = e.fields.clone();
    f.start_time = "10:30".into();
    f.end_time = "11:30".into();
    let out = text(&changed(
        apply(raw.as_bytes(), &k, &e, &f, NOW, "me@example.org").unwrap(),
    ));
    for i in [0, 99, 100, 149] {
        assert_eq!(
            out.matches(&format!("mailto:p{i}@example.org")).count(),
            2,
            "p{i} on the series and on the changed day"
        );
    }
    assert_eq!(out.matches("PARTSTAT=NEEDS-ACTION").count(), 300);
    assert_eq!(out.matches("PARTSTAT=ACCEPTED").count(), 0);
}

#[test]
fn attendee_changes_reach_the_changed_days_too() {
    // CR 6: Bob removed and Carol added on the series reach its moved day.
    let raw = big_meeting(2).replace("p1@example.org", "bob@example.org");
    let k = key("big-1");
    let e = editor(raw.as_bytes(), &k, "me@example.org").unwrap();
    let mut f = e.fields.clone();
    f.attendees = vec!["p0@example.org".into(), "carol@example.org".into()];
    let out = text(&changed(
        apply(raw.as_bytes(), &k, &e, &f, NOW, "me@example.org").unwrap(),
    ))
    .replace("\r\n ", "");
    assert!(!out.contains("bob@example.org"));
    assert_eq!(out.matches("mailto:carol@example.org").count(), 2);
    assert_eq!(out.matches("mailto:p0@example.org").count(), 2);
    // Everyone told counts the people before and the one added.
    assert_eq!(people_told(&e.fields, &f, 2), 3);
}
