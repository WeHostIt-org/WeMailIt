//! Reading calendar files into items: grouping by identity, the zones each
//! item needs, made identities, and every limit before the work.

use super::*;

const FILE: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Example//Conference//EN\r\n\
METHOD:PUBLISH\r\n\
X-WR-CALNAME:Conference 2027\r\n\
BEGIN:VTIMEZONE\r\n\
TZID:Europe/London\r\n\
BEGIN:STANDARD\r\n\
DTSTART:19701025T020000\r\n\
TZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0000\r\n\
END:STANDARD\r\n\
END:VTIMEZONE\r\n\
BEGIN:VTIMEZONE\r\n\
TZID:Europe/Paris\r\n\
BEGIN:STANDARD\r\n\
DTSTART:19701025T030000\r\n\
TZOFFSETFROM:+0200\r\n\
TZOFFSETTO:+0100\r\n\
END:STANDARD\r\n\
END:VTIMEZONE\r\n\
BEGIN:VEVENT\r\n\
UID:keynote@example.org\r\n\
DTSTAMP:20270101T000000Z\r\n\
DTSTART;TZID=Europe/London:20270309T090000\r\n\
DTEND;TZID=Europe/London:20270309T103000\r\n\
SUMMARY:Opening Keynote\r\n\
LOCATION:Hall A\r\n\
END:VEVENT\r\n\
BEGIN:VTODO\r\n\
UID:todo@example.org\r\n\
SUMMARY:Not an event\r\n\
END:VTODO\r\n\
BEGIN:VEVENT\r\n\
UID:dinner@example.org\r\n\
DTSTAMP:20270101T000000Z\r\n\
DTSTART:20270309T190000Z\r\n\
SUMMARY:Speakers' Dinner\r\n\
ORGANIZER:mailto:chair@example.org\r\n\
ATTENDEE:mailto:a@example.org\r\n\
ATTENDEE:mailto:b@example.org\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:keynote@example.org\r\n\
RECURRENCE-ID;TZID=Europe/London:20270310T090000\r\n\
DTSTAMP:20270101T000000Z\r\n\
DTSTART;TZID=Europe/London:20270310T100000\r\n\
SUMMARY:Opening Keynote (moved)\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

fn text(item: &FileItem) -> String {
    String::from_utf8(item.raw.clone()).unwrap()
}

#[test]
fn a_file_becomes_one_item_per_identity_with_the_zones_it_names() {
    let file = split(FILE.as_bytes()).unwrap();
    assert_eq!(file.name.as_deref(), Some("Conference 2027"));
    assert_eq!(file.events, 3, "the task is not counted");
    assert_eq!(file.left_out, 0);
    let uids: Vec<&str> = file.items.iter().map(|i| i.uid.as_str()).collect();
    assert_eq!(uids, ["keynote@example.org", "dinner@example.org"]);
    let keynote = text(&file.items[0]);
    assert_eq!(file.items[0].events, 2, "the series and its changed day");
    assert!(keynote.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:"));
    assert!(keynote.ends_with("END:VCALENDAR\r\n"));
    assert!(keynote.contains("TZID:Europe/London"));
    assert!(!keynote.contains("Europe/Paris"), "only the zones it names");
    assert!(
        !keynote.contains("METHOD"),
        "the file's METHOD is not carried"
    );
    assert!(!keynote.contains("VTODO"));
    assert!(keynote.contains("Opening Keynote (moved)"));
    let dinner = text(&file.items[1]);
    assert!(!dinner.contains("VTIMEZONE"));
    assert!(
        dinner.contains("ATTENDEE"),
        "people are left out later, per use"
    );
    // Each item reads as a calendar item does.
    for item in &file.items {
        let rows = crate::calendar::event::index_rows_guarded(&item.raw).unwrap();
        assert_eq!(rows.len(), item.events as usize);
    }
}

#[test]
fn files_past_the_limits_are_refused_before_reading() {
    let big = vec![b'A'; MAX_FILE_BYTES + 1];
    assert_eq!(split(&big), Err(FileProblem::TooLarge));

    let mut many = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for i in 0..=MAX_FILE_EVENTS {
        let _ = write!(
            many,
            "BEGIN:VEVENT\r\nUID:{i}\r\nDTSTART:20270101T000000Z\r\nEND:VEVENT\r\n"
        );
    }
    many.push_str("END:VCALENDAR\r\n");
    assert!(many.len() < MAX_FILE_BYTES);
    assert_eq!(split(many.as_bytes()), Err(FileProblem::TooManyEvents));

    let long_line = format!(
        "BEGIN:VCALENDAR\r\nX-LONG:{}\r\nEND:VCALENDAR\r\n",
        "x".repeat(ical::MAX_LINE_BYTES + 1)
    );
    assert_eq!(split(long_line.as_bytes()), Err(FileProblem::TooLarge));

    let lines = "\r\n".repeat(MAX_FILE_LINES + 1);
    assert_eq!(split(lines.as_bytes()), Err(FileProblem::TooLarge));

    let deep = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nBEGIN:VALARM\r\nBEGIN:X\r\nBEGIN:Y\r\n\
                END:Y\r\nEND:X\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(split(deep.as_bytes()), Err(FileProblem::TooLarge));
}

#[test]
fn what_is_not_a_calendar_says_so() {
    assert_eq!(
        split(b"<html><body>Not here</body></html>"),
        Err(FileProblem::NotCalendar)
    );
    assert_eq!(split(b""), Err(FileProblem::NotCalendar));
    assert_eq!(
        split(b"BEGIN:VCARD\r\nFN:Ada\r\nEND:VCARD\r\n"),
        Err(FileProblem::NotCalendar)
    );
    assert_eq!(
        split(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"),
        Err(FileProblem::Broken)
    );
    assert_eq!(
        split(b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\n"),
        Err(FileProblem::Broken)
    );
    assert_eq!(
        split(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n"),
        Err(FileProblem::NoEvents)
    );
}

#[test]
fn an_event_without_a_usable_uid_gets_a_stable_one_of_its_own() {
    let long = "u".repeat(MAX_UID_BYTES + 1);
    let file_text = format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART:20270101T090000Z\nSUMMARY:No identity\n\
         END:VEVENT\nBEGIN:VEVENT\nUID:{long}\nDTSTART:20270102T090000Z\nSUMMARY:Too long\n\
         END:VEVENT\nEND:VCALENDAR\n"
    );
    let first = split(file_text.as_bytes()).unwrap();
    let again = split(file_text.as_bytes()).unwrap();
    assert_eq!(first, again, "the same file gives the same identities");
    assert_eq!(first.items.len(), 2);
    for item in &first.items {
        assert!(item.uid.starts_with("wemailit-import-"));
        let raw = text(item);
        assert!(raw.contains(&format!("UID:{}\r\n", item.uid)));
        assert!(!raw.contains(&long));
        assert!(raw.contains("\r\n"), "lines end with CRLF");
        assert!(!raw.replace("\r\n", "").contains('\n'));
    }
    assert_ne!(first.items[0].uid, first.items[1].uid);
}

#[test]
fn folded_lines_bom_and_nul_are_read_and_kept_safely() {
    let file_text = "\u{FEFF}BEGIN:VCALENDAR\r\nX-WR-CALNAME:UK\r\n  Holidays\\, Official\r\n\
                     BEGIN:VEVENT\r\nUID:a@b\r\nDTSTART;VALUE=DATE:20271225\r\nSUMMARY:Christ\r\n mas\0Day\r\n\
                     END:VEVENT\r\nEND:VCALENDAR\r\nBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:after\r\n\
                     END:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = split(file_text.as_bytes()).unwrap();
    assert_eq!(file.name.as_deref(), Some("UK Holidays, Official"));
    assert_eq!(file.items.len(), 1, "only the first VCALENDAR is read");
    let raw = text(&file.items[0]);
    assert!(!raw.contains('\0'));
    assert!(
        raw.contains("SUMMARY:Christ\r\n mas"),
        "folds are kept as written"
    );
}

#[test]
fn an_identity_too_large_for_one_item_is_left_out_and_counted() {
    let mut file_text = String::from("BEGIN:VCALENDAR\r\n");
    let filler = "x".repeat(200_000);
    for n in 0..6 {
        let _ = write!(
            file_text,
            "BEGIN:VEVENT\r\nUID:big\r\nRECURRENCE-ID:2027010{n}T090000Z\r\n\
             DTSTART:2027010{n}T090000Z\r\nDESCRIPTION:{filler}\r\nEND:VEVENT\r\n"
        );
    }
    file_text.push_str(
        "BEGIN:VEVENT\r\nUID:small\r\nDTSTART:20270101T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let file = split(file_text.as_bytes()).unwrap();
    assert_eq!(file.left_out, 1);
    assert_eq!(file.items.len(), 1);
    assert_eq!(file.items[0].uid, "small");
}
