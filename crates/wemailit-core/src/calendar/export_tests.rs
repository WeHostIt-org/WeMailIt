//! Joining stored items into one calendar file (decision D4), the file name
//! (D5) and the dates (D3).

use super::*;

const BERLIN: &str = "BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:STANDARD\r\n\
DTSTART:19701025T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\n\
DTSTART:19700329T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

/// A stored item: `VCALENDAR` with the server's own lines around `body`.
fn item(body: &str) -> Vec<u8> {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Inverse inc./SOGo 5//EN\r\n\
         METHOD:PUBLISH\r\n{body}END:VCALENDAR\r\n"
    )
    .into_bytes()
}

fn event(uid: &str, extra: &str) -> String {
    format!(
        "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n\
         DTSTART;TZID=Europe/Berlin:20260310T090000\r\nDTEND;TZID=Europe/Berlin:20260310T100000\r\n\
         SUMMARY:{uid}\r\n{extra}END:VEVENT\r\n"
    )
}

fn join(name: &str, items: &[Vec<u8>]) -> Joined {
    let mut j = Joiner::new(name, MAX_EXPORT_BYTES);
    for i in items {
        assert!(j.push(i));
    }
    j.finish()
}

#[test]
fn items_become_one_calendar_with_each_event_as_stored() {
    let a = event(
        "review",
        "RRULE:FREQ=WEEKLY;COUNT=4\r\nDESCRIPTION:A long line that the server\r\n  folded here\r\n",
    );
    let b = event("dentist", "");
    let out = join(
        "Work",
        &[item(&format!("{BERLIN}{a}")), item(&format!("{BERLIN}{b}"))],
    );
    assert_eq!((out.count, out.skipped, out.zone_clashes), (2, 0, 0));
    assert_eq!(
        out.text,
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:{PRODID}\r\nCALSCALE:GREGORIAN\r\n\
             X-WR-CALNAME:Work\r\n{BERLIN}{a}{b}END:VCALENDAR\r\n"
        )
    );
    // One calendar, the server's own lines gone, the folded line kept.
    assert_eq!(out.text.matches("BEGIN:VCALENDAR").count(), 1);
    assert!(!out.text.contains("SOGo"));
    assert!(!out.text.contains("METHOD:"));
    assert!(out.text.contains("server\r\n  folded here\r\n"));
    // WeMailIt's own import reads the file back: two events, one zone each.
    let read = crate::calendar::file::split(out.text.as_bytes()).unwrap();
    assert_eq!(read.items.len(), 2);
}

#[test]
fn a_series_comes_with_its_changed_days_in_one_piece() {
    let series = event("standup", "RRULE:FREQ=DAILY;COUNT=5\r\n");
    let changed = event(
        "standup",
        "RECURRENCE-ID;TZID=Europe/Berlin:20260312T090000\r\n",
    );
    let out = join("Team", &[item(&format!("{BERLIN}{series}{changed}"))]);
    assert_eq!(out.count, 1, "one stored item, one event");
    assert!(out.text.contains(&format!("{series}{changed}")));
}

#[test]
fn wemailits_own_lines_are_left_out_wherever_they_are() {
    let body = "BEGIN:VEVENT\r\nUID:m\r\nX-WEMAILIT-ADDED-FROM:message-7\r\n\
                x-wemailit-other;X=1:a long value that goes on\r\n  and on\r\n\
                SUMMARY:Planning\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\n\
                X-WEMAILIT-SNOOZE:1\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n\
                X-OTHER-APP:kept\r\nEND:VEVENT\r\n";
    let out = join("Work", &[item(body)]);
    assert!(!out.text.to_ascii_uppercase().contains("X-WEMAILIT-"));
    assert!(
        !out.text.contains("and on"),
        "a folded line goes with its line"
    );
    assert!(out.text.contains("X-OTHER-APP:kept\r\n"));
    assert!(out.text.contains(
        "BEGIN:VEVENT\r\nUID:m\r\nSUMMARY:Planning\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\n\
         TRIGGER:-PT15M\r\nEND:VALARM\r\n"
    ));
}

#[test]
fn each_time_zone_is_written_once_and_a_different_one_of_the_same_name_is_renamed() {
    let other_berlin = BERLIN.replace("+0200\r\nTZOFFSETTO:+0100", "+0300\r\nTZOFFSETTO:+0100");
    let tokyo = "BEGIN:VTIMEZONE\r\nTZID:Asia/Tokyo\r\nBEGIN:STANDARD\r\n\
                 DTSTART:19700101T000000\r\nTZOFFSETFROM:+0900\r\nTZOFFSETTO:+0900\r\n\
                 END:STANDARD\r\nEND:VTIMEZONE\r\n";
    let out = join(
        "Work",
        &[
            item(&format!("{BERLIN}{}", event("a", ""))),
            item(&format!("{BERLIN}{}", event("b", ""))),
            item(&format!("{other_berlin}{tokyo}{}", event("c", ""))),
            // The same other definition again: written once, under the
            // name it got the first time.
            item(&format!("{other_berlin}{}", event("d", ""))),
        ],
    );
    assert_eq!(out.count, 4);
    assert_eq!(out.zone_clashes, 1, "the other Berlin rule is renamed once");
    // Exact duplicates are merged.
    assert_eq!(out.text.matches("TZID:Europe/Berlin\r\n").count(), 1);
    assert!(out.text.contains(BERLIN));
    // The other definition is kept under a name of its own…
    assert_eq!(out.text.matches("TZID:Europe/Berlin (2)\r\n").count(), 1);
    assert!(out.text.contains("+0300"));
    // …and the events of its items name it; the others are untouched.
    assert!(out.text.contains(&event("a", "")));
    assert!(out.text.contains(&event("b", "")));
    for uid in ["c", "d"] {
        assert!(out
            .text
            .contains(&event(uid, "").replace("TZID=Europe/Berlin:", "TZID=Europe/Berlin (2):")));
    }
    assert_eq!(out.text.matches("TZID:Asia/Tokyo\r\n").count(), 1);
    // Every zone comes before the first event.
    let last_zone = out.text.rfind("END:VTIMEZONE").unwrap();
    assert!(last_zone < out.text.find("BEGIN:VEVENT").unwrap());
    // WeMailIt's own import reads the file back.
    let read = crate::calendar::file::split(out.text.as_bytes()).unwrap();
    assert_eq!(read.items.len(), 4);
}

#[test]
fn two_customized_time_zones_from_outlook_both_survive_with_their_times() {
    // Outlook names many different zones "Customized Time Zone"; parameters
    // may quote the name, and DTSTART, DTEND, EXDATE and RECURRENCE-ID all
    // name it.
    let zone = |offset: &str| {
        format!(
            "BEGIN:VTIMEZONE\r\nTZID:Customized Time Zone\r\nBEGIN:STANDARD\r\n\
             DTSTART:16010101T000000\r\nTZOFFSETFROM:{offset}\r\nTZOFFSETTO:{offset}\r\n\
             END:STANDARD\r\nEND:VTIMEZONE\r\n"
        )
    };
    let meeting = |uid: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n\
             DTSTART;TZID=\"Customized Time Zone\":20260310T090000\r\n\
             DTEND;VALUE=DATE-TIME;TZID=Customized Time Zone:20260310T100000\r\n\
             RRULE:FREQ=DAILY;COUNT=3\r\n\
             EXDATE;TZID=Customized Time Zone:20260311T090000\r\n\
             SUMMARY:{uid}\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n\
             RECURRENCE-ID;TZID=Customized Time Zone:20260312T090000\r\n\
             DTSTART;TZID=Customized Time Zone:20260312T110000\r\n\
             DURATION:PT1H\r\nSUMMARY:{uid} moved\r\nEND:VEVENT\r\n"
        )
    };
    let tokyo = format!("{}{}", zone("+0900"), meeting("tokyo"));
    let new_york = format!("{}{}", zone("-0500"), meeting("new-york"));
    let out = join("Work", &[item(&tokyo), item(&new_york)]);
    assert_eq!((out.count, out.skipped, out.zone_clashes), (2, 0, 1));
    // Both definitions survive, each under its own name.
    assert!(out.text.contains(&zone("+0900")));
    assert!(out.text.contains(
        &zone("-0500").replace("TZID:Customized Time Zone", "TZID:Customized Time Zone (2)")
    ));
    // The first item is as stored; every zone parameter of the second names
    // its own zone, so no time shifts.
    assert!(out.text.contains(&meeting("tokyo")));
    let second = &out.text[out.text.find("UID:new-york").unwrap()..];
    assert_eq!(second.matches("TZID=Customized Time Zone (2):").count(), 5);
    assert!(!second.contains("TZID=Customized Time Zone:"));
    assert!(!second.contains("TZID=\"Customized Time Zone\""));
    assert!(second.contains("DTEND;VALUE=DATE-TIME;TZID=Customized Time Zone (2):20260310T100000"));
    // WeMailIt's own import reads the file back.
    let read = crate::calendar::file::split(out.text.as_bytes()).unwrap();
    assert_eq!(read.items.len(), 2);
}

#[test]
fn a_renamed_zone_with_a_name_that_needs_quotes_is_quoted() {
    let zone = |offset: &str| {
        format!(
            "BEGIN:VTIMEZONE\r\nTZID:(UTC+01:00) Amsterdam\\, Berlin\r\nBEGIN:STANDARD\r\n\
             DTSTART:16010101T000000\r\nTZOFFSETFROM:{offset}\r\nTZOFFSETTO:{offset}\r\n\
             END:STANDARD\r\nEND:VTIMEZONE\r\n"
        )
    };
    let ev = "BEGIN:VEVENT\r\nUID:q\r\n\
              DTSTART;TZID=\"(UTC+01:00) Amsterdam\\, Berlin\":20260310T090000\r\n\
              END:VEVENT\r\n";
    let out = join(
        "Work",
        &[
            item(&format!("{}{ev}", zone("+0100"))),
            item(&format!(
                "{}{}",
                zone("+0200"),
                ev.replace("UID:q", "UID:r")
            )),
        ],
    );
    assert_eq!(out.zone_clashes, 1);
    assert!(out
        .text
        .contains("DTSTART;TZID=\"(UTC+01:00) Amsterdam\\, Berlin (2)\":20260310T090000\r\n"));
}

#[test]
fn only_alarms_may_be_inside_an_event_and_no_calendar_inside_another() {
    let good = item(&event(
        "ok",
        "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n",
    ));
    // A second calendar inside an event, carrying an invitation: the file
    // would end early for readers that stop at its END:VCALENDAR.
    let smuggled = item(&event(
        "inner",
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\n\
         END:VCALENDAR\r\n",
    ));
    // A calendar beside the events, and other components inside an event,
    // a zone or an alarm.
    let beside = item(&format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n{}",
        event("beside", "")
    ));
    let odd = item(&event("odd", "BEGIN:X-THING\r\nX:1\r\nEND:X-THING\r\n"));
    let in_alarm = item(&event(
        "deep",
        "BEGIN:VALARM\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\nEND:VALARM\r\n",
    ));
    let in_zone = item(&format!(
        "{}{}",
        BERLIN.replace(
            "BEGIN:DAYLIGHT",
            "BEGIN:VEVENT\r\nEND:VEVENT\r\nBEGIN:DAYLIGHT"
        ),
        event("zone", "")
    ));
    let out = join("Work", &[good, smuggled, beside, odd, in_alarm, in_zone]);
    assert_eq!((out.count, out.skipped), (1, 5));
    assert_eq!(out.text.matches("BEGIN:VCALENDAR").count(), 1);
    assert_eq!(out.text.matches("END:VCALENDAR").count(), 1);
    assert!(!out.text.contains("METHOD"));
    assert!(out.text.contains("BEGIN:VALARM\r\nACTION:DISPLAY\r\n"));
}

#[test]
fn the_file_is_also_bounded_as_escaped_in_json() {
    // Control characters take 6 bytes each in the server's JSON answer.
    let controls = "\u{1}".repeat(400);
    let noisy = item(&event("noisy", &format!("DESCRIPTION:{controls}\r\n")));
    let mut j = Joiner::new("Work", 1000);
    assert!(json_len(&String::from_utf8(noisy.clone()).unwrap()) > 2000);
    assert!(
        String::from_utf8(noisy.clone()).unwrap().len() < 1000,
        "small as a file"
    );
    assert!(!j.push(&noisy), "too large once escaped");
    assert_eq!(j.finish().count, 0);
    assert_eq!(json_len("a\"\\\r\n\u{1}é"), 1 + 2 + 2 + 2 + 2 + 6 + 2);
    assert_eq!(
        json_len("a\"\\\r\n\u{1}é"),
        serde_json::to_string("a\"\\\r\n\u{1}é").unwrap().len() - 2
    );
}

#[test]
fn line_ends_are_written_as_crlf_and_a_lone_cr_ends_a_line() {
    let lf = b"BEGIN:VCALENDAR\nVERSION:2.0\nBEGIN:VEVENT\nUID:lf\nSUMMARY:Lunch\nEND:VEVENT\nEND:VCALENDAR\n";
    let out = join("Work", &[lf.to_vec()]);
    assert!(out
        .text
        .contains("BEGIN:VEVENT\r\nUID:lf\r\nSUMMARY:Lunch\r\nEND:VEVENT\r\n"));
    // A lone carriage return is a line end for WeMailIt as for other readers,
    // so what follows it cannot hide in the summary.
    let lone =
        item("BEGIN:VEVENT\r\nUID:cr\r\nSUMMARY:Hi\rX-WEMAILIT-ADDED-FROM:x\r\nEND:VEVENT\r\n");
    let out = join("Work", &[lone]);
    assert!(out.text.contains("SUMMARY:Hi\r\nEND:VEVENT\r\n"));
    assert!(!out.text.replace("\r\n", "").contains('\r'));
}

#[test]
fn unreadable_items_are_counted_and_tasks_are_not_events() {
    let task = item("BEGIN:VTODO\r\nUID:t\r\nSUMMARY:Buy milk\r\nEND:VTODO\r\n");
    let broken = item("BEGIN:VEVENT\r\nUID:x\r\nEND:VTODO\r\n");
    let unclosed = b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:y\r\nEND:VEVENT\r\n".to_vec();
    let not_calendar = b"BEGIN:VCARD\r\nEND:VCARD\r\n".to_vec();
    let not_text = vec![0xff, 0xfe, b'B'];
    let good = item(&event("ok", ""));
    let out = join(
        "Work",
        &[task, broken, unclosed, not_calendar, not_text, good],
    );
    assert_eq!((out.count, out.skipped), (1, 4));
    assert!(!out.text.contains("VTODO"));
}

#[test]
fn nothing_to_export_makes_no_file() {
    let out = join("Work", &[]);
    assert_eq!((out.count, out.text.as_str()), (0, ""));
}

#[test]
fn deep_nesting_is_not_read() {
    let mut body = String::from("BEGIN:VEVENT\r\nUID:d\r\n");
    for _ in 0..MAX_DEPTH {
        body.push_str("BEGIN:X-DEEP\r\n");
    }
    for _ in 0..MAX_DEPTH {
        body.push_str("END:X-DEEP\r\n");
    }
    body.push_str("END:VEVENT\r\n");
    let out = join("Work", &[item(&body)]);
    assert_eq!((out.count, out.skipped), (0, 1));
}

#[test]
fn a_file_past_its_size_is_refused_without_the_item_that_passes_it() {
    let one = item(&event("a", ""));
    let mut j = Joiner::new("Work", 600);
    assert!(j.push(&one));
    let before = j.size();
    let big = item(&event("b", &format!("DESCRIPTION:{}\r\n", "x".repeat(400))));
    assert!(!j.push(&big));
    assert_eq!(j.size(), before, "nothing of the item that did not fit");
    let out = j.finish();
    assert_eq!(out.count, 1);
    assert!(out.text.len() <= 600);
}

#[test]
fn the_calendar_name_is_escaped_folded_and_cleaned() {
    let long = format!("Team; Rota, North\\South {}", "é".repeat(60));
    let out = join(&long, &[item(&event("a", ""))]);
    let header = out.text.split("BEGIN:VEVENT").next().unwrap();
    assert!(header.contains("X-WR-CALNAME:Team\\; Rota\\, North\\\\South"));
    for line in header.split("\r\n") {
        assert!(line.len() <= FOLD_BYTES, "{line:?}");
    }
    let hidden = join("Wo\u{202e}rk\u{0007}", &[item(&event("a", ""))]);
    assert!(!hidden.text.contains('\u{202e}'));
    assert!(!hidden.text.contains('\u{0007}'));
    // No name: no X-WR-CALNAME line.
    assert!(!join(" ", &[item(&event("a", ""))])
        .text
        .contains("X-WR-CALNAME"));
}

#[test]
fn the_file_is_named_after_the_calendar_and_the_dates() {
    let dates = ExportDates {
        from: "2026-01-01".into(),
        to: "2026-12-31".into(),
        time_zone: "Europe/Berlin".into(),
    };
    assert_eq!(export_file_name("Work", None), "Work.ics");
    assert_eq!(
        export_file_name(" Work ", Some(&dates)),
        "Work 2026-01-01 to 2026-12-31.ics"
    );
    assert_eq!(export_file_name("a/b:c", None), "a_b_c.ics");
    assert_eq!(export_file_name("CON", None), "_CON.ics");
    assert_eq!(export_file_name("", None), "calendar.ics");
    assert_eq!(export_file_name("///", None), "calendar.ics");
    assert_eq!(
        export_file_name("\u{202e}", Some(&dates)),
        "calendar 2026-01-01 to 2026-12-31.ics"
    );
    let long = export_file_name(&"x".repeat(500), Some(&dates));
    assert_eq!(long.rsplit_once('.').map(|(_, ext)| ext), Some("ics"));
    assert!(export_file_name(&"x".repeat(500), None).chars().count() <= 120);
}

#[test]
fn dates_are_whole_days_in_the_zone_given() {
    let berlin = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
    let d = |from: &str, to: &str| ExportDates {
        from: from.into(),
        to: to.into(),
        time_zone: "Europe/Berlin".into(),
    };
    // 1 Jan 2026 00:00 in Berlin is 31 Dec 2025 23:00 UTC; the last day ends
    // at midnight starting the next.
    assert_eq!(
        window_of(&d("2026-01-01", "2026-01-01"), &berlin).unwrap(),
        (1_767_222_000, 1_767_308_400)
    );
    // The day the clocks go forward has 23 hours.
    let (a, b) = window_of(&d("2026-03-29", "2026-03-29"), &berlin).unwrap();
    assert_eq!(b - a, 23 * 3600);
    for (from, to, field) in [
        ("2026-1-01", "2026-12-31", "from"),
        ("2026-01-01", "31.12.2026", "to"),
        ("2026-02-30", "2026-12-31", "from"),
        ("2026-12-31", "2026-01-01", "to"),
        // 10 years and a day, the last day included.
        ("2026-01-01", "2036-01-01", "to"),
    ] {
        match window_of(&d(from, to), &berlin) {
            Err(crate::error::Error::InvalidConfig { field: f, .. }) => {
                assert_eq!(f, field, "{from} {to}");
            }
            other => panic!("{from} {to}: {other:?}"),
        }
    }
    assert!(window_of(&d("2026-01-01", "2035-12-31"), &berlin).is_ok());
    // The server checks the same before an export counts as a download.
    assert_eq!(export_dates_problem(&d("2026-01-01", "2035-12-31")), None);
    assert_eq!(
        export_dates_problem(&d("2026-01-01", "2036-01-01")),
        Some("to")
    );
    assert_eq!(
        export_dates_problem(&ExportDates {
            time_zone: "Mars/Olympus".into(),
            ..d("2026-01-01", "2026-01-02")
        }),
        Some("timeZone")
    );
}
