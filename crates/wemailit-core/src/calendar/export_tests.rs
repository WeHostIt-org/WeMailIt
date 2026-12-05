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
fn each_time_zone_is_written_once_and_the_first_definition_wins() {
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
        ],
    );
    assert_eq!(out.count, 3);
    assert_eq!(out.zone_clashes, 1, "the second Berlin rule is dropped");
    assert_eq!(out.text.matches("TZID:Europe/Berlin\r\n").count(), 1);
    assert!(out.text.contains(BERLIN));
    assert!(!out.text.contains("+0300"));
    assert_eq!(out.text.matches("TZID:Asia/Tokyo\r\n").count(), 1);
    // Every zone comes before the first event.
    let last_zone = out.text.rfind("END:VTIMEZONE").unwrap();
    assert!(last_zone < out.text.find("BEGIN:VEVENT").unwrap());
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
        ("2026-01-01", "2036-01-02", "to"),
    ] {
        match window_of(&d(from, to), &berlin) {
            Err(crate::error::Error::InvalidConfig { field: f, .. }) => {
                assert_eq!(f, field, "{from} {to}");
            }
            other => panic!("{from} {to}: {other:?}"),
        }
    }
    assert!(window_of(&d("2026-01-01", "2036-01-01"), &berlin).is_ok());
}
