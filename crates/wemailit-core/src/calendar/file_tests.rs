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
    // A calendar without events is a calendar (a new feed, or one emptied
    // at the end of a season); an import refuses it.
    let empty =
        split(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:On Call\r\nEND:VCALENDAR\r\n")
            .unwrap();
    assert_eq!(empty.events, 0);
    assert_eq!(empty.items, Vec::new());
    assert_eq!(empty.name.as_deref(), Some("On Call"));
    assert_eq!(
        read_for_import(b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n"),
        Err(FileProblem::NoEvents)
    );
}

/// A zone definition of about `bytes`, named `id`.
fn zone(id: &str, bytes: usize) -> String {
    format!(
        "BEGIN:VTIMEZONE\r\nTZID:{id}\r\nX-PAD:{}\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\n\
         TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
        "p".repeat(bytes)
    )
}

#[test]
fn a_hostile_file_cannot_grow_into_gigabytes() {
    // 100 zones of 10 KB, and 1,500 events each naming 60 of them: copied
    // into every item that would be 1,500 × 500 KB (750 MB). The total cap
    // refuses it as soon as the items pass 20 MB together.
    let mut text = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for z in 0..100 {
        text.push_str(&zone(&format!("z{z:03}"), 10_000));
    }
    for e in 0..1_500 {
        let _ = write!(
            text,
            "BEGIN:VEVENT\r\nUID:e{e}\r\nDTSTART:20270101T090000Z\r\n"
        );
        for z in 0..60 {
            let _ = write!(text, "X-A;TZID=z{z:03}:1\r\n");
        }
        text.push_str("END:VEVENT\r\n");
    }
    text.push_str("END:VCALENDAR\r\n");
    assert!(text.len() < MAX_FILE_BYTES);
    let started = Instant::now();
    assert_eq!(split(text.as_bytes()), Err(FileProblem::TooLarge));
    assert!(started.elapsed() < READ_TIME_LIMIT);

    // Zones too large for one item: every item is left out as soon as it
    // passes 1 MB (it never grows past it), and nothing is kept.
    let mut text = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for z in 0..30 {
        text.push_str(&zone(&format!("w{z:02}"), 60_000));
    }
    for e in 0..300 {
        let _ = write!(
            text,
            "BEGIN:VEVENT\r\nUID:w{e}\r\nDTSTART:20270101T090000Z\r\n"
        );
        for z in 0..30 {
            let _ = write!(text, "X-A;TZID=w{z:02}:1\r\n");
        }
        text.push_str("END:VEVENT\r\n");
    }
    text.push_str("END:VCALENDAR\r\n");
    let file = split(text.as_bytes()).unwrap();
    assert_eq!(file.items, Vec::new());
    assert_eq!(file.left_out, 300);

    // A zone definition over 64 KB, and zones past 100, are not kept; an
    // event carries at most 50 zones.
    let mut text = String::from("BEGIN:VCALENDAR\r\n");
    text.push_str(&zone("huge", MAX_ZONE_BYTES + 1));
    for z in 0..(MAX_FILE_ZONES + 5) {
        text.push_str(&zone(&format!("n{z:03}"), 10));
    }
    text.push_str("BEGIN:VEVENT\r\nUID:one\r\nDTSTART;TZID=huge:20270101T090000\r\n");
    for z in 0..(MAX_FILE_ZONES + 5) {
        let _ = write!(text, "X-A;TZID=n{z:03}:1\r\n");
    }
    text.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    let file = split(text.as_bytes()).unwrap();
    let raw = String::from_utf8(file.items[0].raw.clone()).unwrap();
    assert!(!raw.contains("TZID:huge"));
    // `huge` is one of the 50 the event names, but not kept.
    assert_eq!(raw.matches("BEGIN:VTIMEZONE").count(), MAX_ITEM_ZONES - 1);
}

#[test]
fn reading_stops_at_its_deadline() {
    let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert_eq!(
        split_before(FILE.as_bytes(), past),
        Err(FileProblem::TooComplex)
    );
}

#[test]
fn a_lone_carriage_return_is_a_line_break_for_every_reader() {
    // A DESCRIPTION hiding an ATTENDEE behind a lone CR: a calendar server
    // that breaks lines at CR would read an attendee WeMailIt did not see.
    let smuggled = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:s@x\r\nDTSTART:20270101T090000Z\r\n\
                    SUMMARY:Lunch\rATTENDEE;RSVP=TRUE:mailto:victim@example.org\r\n\
                    DESCRIPTION:a\u{2028}b\u{85}c\u{1b}d\rORGANIZER:mailto:x@example.org\n\
                    END:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = split(smuggled.as_bytes()).unwrap();
    let raw = text(&file.items[0]);
    assert!(raw.contains("SUMMARY:Lunch\r\nATTENDEE;RSVP=TRUE:mailto:victim@example.org\r\n"));
    assert!(raw.contains("DESCRIPTION:a b c d\r\nORGANIZER:"));
    assert!(!raw.replace("\r\n", "").contains(['\r', '\n']));
    // WeMailIt sees the attendee now, so the copy leaves it out.
    let facts = facts(&file.items[0].raw, "s@x");
    assert_eq!(facts.people, 2);
    let copy = crate::calendar::transfer::copy_as_own(&file.items[0].raw, "s@x", 0, None).unwrap();
    assert!(safe_to_send(&copy), "{}", String::from_utf8_lossy(&copy));
}

#[test]
fn only_an_item_with_one_reading_and_nobody_in_it_is_sent() {
    let cal = |inner: &[u8]| {
        let mut out = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\n".to_vec();
        out.extend_from_slice(inner);
        out.extend_from_slice(b"END:VCALENDAR\r\n");
        out
    };
    let oks: [&[u8]; 3] = [
        b"BEGIN:VEVENT\r\nUID:a\r\nSUMMARY:x\r\n y\r\nEND:VEVENT\r\n",
        b"BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+0100\r\nEND:STANDARD\r\n\
          BEGIN:DAYLIGHT\r\nTZOFFSETTO:+0200\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
          BEGIN:VEVENT\r\nUID:a\r\nX-WR-THING;X-P=\"a.b\":c.d\r\n\
          BEGIN:VALARM\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nUID:a\r\nDESCRIPTION:ORGANIZER:mailto:a@b\r\nEND:VEVENT\r\n",
    ];
    for inner in oks {
        let body = cal(inner);
        assert!(safe_to_send(&body), "{}", String::from_utf8_lossy(&body));
    }
    let refused: [&[u8]; 17] = [
        b"BEGIN:VEVENT\r\nSUMMARY:x\rATTENDEE:mailto:a@b\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nSUMMARY:x\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nATTENDEE:mailto:a@b\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\norganizer;CN=x:mailto:a@b\r\nEND:VEVENT\r\n",
        b"METHOD:REQUEST\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nBEGIN:VEVENT\r\nEND:VEVENT\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nSUMMARY:a\x0bb\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nSUMMARY:a\u{2028}b\r\nEND:VEVENT\r\n".as_bytes(),
        b"BEGIN:VEVENT\r\nSUMMARY:\xff\r\nEND:VEVENT\r\n",
        // Recheck N1: a folded name.
        b"BEGIN:VEVENT\r\nORGA\r\n NIZER:mailto:a@b\r\nATTE\r\n\tNDEE:mailto:c@d\r\nEND:VEVENT\r\n",
        // A grouped (dotted) name.
        b"BEGIN:VEVENT\r\nX.ORGANIZER:mailto:a@b\r\nEND:VEVENT\r\n",
        b"BEGIN:VEVENT\r\nX.ATTENDEE:mailto:a@b\r\nEND:VEVENT\r\n",
        // An event inside a time zone, with folded names.
        b"BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:VEVENT\r\nUID:hidden\r\nORGA\r\n NIZER:mailto:a@b\r\n\
          END:VEVENT\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\n",
        // An event inside an event behind a folded BEGIN.
        b"BEGIN:VEVENT\r\nUID:a\r\nBEGIN:VEV\r\n ENT\r\nUID:hidden\r\nEND:VEVENT\r\nEND:VEVENT\r\n",
        // Another component in an event, or one the calendar does not hold.
        b"BEGIN:VEVENT\r\nBEGIN:VTODO\r\nEND:VTODO\r\nEND:VEVENT\r\n",
        b"BEGIN:VTODO\r\nEND:VTODO\r\n",
        // Unbalanced.
        b"BEGIN:VEVENT\r\nUID:a\r\n",
    ];
    for inner in refused {
        let body = cal(inner);
        assert!(!safe_to_send(&body), "{}", String::from_utf8_lossy(&body));
    }
    // Nothing outside one calendar.
    for body in [
        b"BEGIN:VEVENT\r\nEND:VEVENT\r\n".to_vec(),
        [cal(b""), cal(b"")].concat(),
        [b"ATTENDEE:mailto:a@b\r\n".to_vec(), cal(b"")].concat(),
        [b" folded first\r\n".to_vec(), cal(b"")].concat(),
    ] {
        assert!(!safe_to_send(&body), "{}", String::from_utf8_lossy(&body));
    }
}

#[test]
fn an_invitation_item_reads_one_way_with_its_people() {
    // Recheck N1: people allowed, LF line ends allowed, but no grouped
    // name, no lone CR and no component nested in an event.
    let event = |inner: &str| {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\n\
             ORGANIZER:mailto:boss@example.org\r\nATTENDEE:mailto:ada@example.org\r\n\
             {inner}END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    };
    assert!(reads_one_way(event("").as_bytes()));
    assert!(reads_one_way(event("").replace("\r\n", "\n").as_bytes()));
    for inner in [
        "X.ATTENDEE:mailto:eve@example.net\r\n",
        "X.ORGANIZER:mailto:eve@example.net\r\n",
        "SUMMARY:x\rATTENDEE:mailto:eve@example.net\r\n",
        "BEGIN:VEVENT\r\nUID:hidden\r\nEND:VEVENT\r\n",
        "BEGIN:VTODO\r\nEND:VTODO\r\n",
        "METHOD:REQUEST\r\n",
    ] {
        let body = event(inner);
        assert!(!reads_one_way(body.as_bytes()), "{body}");
    }
}

#[test]
fn a_made_identity_does_not_change_with_the_time_a_file_was_written() {
    let at = |stamp: &str, seq: u32| {
        format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTAMP:{stamp}\r\nSEQUENCE:{seq}\r\n\
             LAST-MODIFIED:{stamp}\r\nCREATED:{stamp}\r\nDTSTART:20270101T090000Z\r\n\
             SUMMARY:Match\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    };
    let a = split(at("20270101T000000Z", 0).as_bytes()).unwrap();
    let b = split(at("20270202T120000Z", 3).as_bytes()).unwrap();
    assert_eq!(a.items[0].uid, b.items[0].uid);
    let other = split(
        at("20270101T000000Z", 0)
            .replace("Match", "Final")
            .as_bytes(),
    )
    .unwrap();
    assert_ne!(a.items[0].uid, other.items[0].uid);
}

#[test]
fn the_preview_knows_when_an_event_ends() {
    let file = split(FILE.as_bytes()).unwrap();
    let keynote = facts(&file.items[0].raw, &file.items[0].uid);
    assert_eq!(keynote.end - keynote.start, 90 * 60);
    let dinner = facts(&file.items[1].raw, &file.items[1].uid);
    assert_eq!(dinner.end, dinner.start);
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

/// A published calendar that names its zone once (`X-WR-TIMEZONE`) and
/// writes its times without one.
const ZONED_FEED: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
X-WR-TIMEZONE:America/New_York\r\n\
BEGIN:VEVENT\r\n\
UID:standup\r\n\
DTSTART:20261201T090000\r\n\
DTEND:20261201T093000\r\n\
RRULE:FREQ=DAILY;UNTIL=20261210T090000\r\n\
EXDATE:20261203T090000,20261204T090000\r\n\
SUMMARY:Standup\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:standup\r\n\
RECURRENCE-ID:20261205T090000\r\n\
DTSTART:20261205T110000\r\n\
DTEND:20261205T113000\r\n\
SUMMARY:Standup (late)\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:holiday\r\n\
DTSTART;VALUE=DATE:20261225\r\n\
SUMMARY:Holiday\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:call\r\n\
DTSTART:20261202T150000Z\r\n\
DTEND;TZID=Europe/Paris:20261202T170000\r\n\
SUMMARY:Call\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

fn item_text(file: &CalendarFile, uid: &str) -> String {
    let item = file.items.iter().find(|i| i.uid == uid).unwrap();
    String::from_utf8(item.raw.clone()).unwrap()
}

#[test]
fn the_calendars_own_zone_is_read_only_when_wemailit_knows_it() {
    assert_eq!(
        split(ZONED_FEED.as_bytes()).unwrap().zone.as_deref(),
        Some("America/New_York")
    );
    for bad in [
        "Not/A_Zone",
        "../../etc/passwd",
        "America/New York",
        "\"Europe/Paris\"",
        "",
    ] {
        let text = ZONED_FEED.replace("America/New_York", bad);
        assert_eq!(split(text.as_bytes()).unwrap().zone, None, "{bad:?}");
    }
    // Only the calendar's own line counts, not one inside an event.
    let inside = ZONED_FEED
        .replace("X-WR-TIMEZONE:America/New_York\r\n", "")
        .replace(
            "SUMMARY:Holiday\r\n",
            "SUMMARY:Holiday\r\nX-WR-TIMEZONE:Europe/Paris\r\n",
        );
    assert_eq!(split(inside.as_bytes()).unwrap().zone, None);
}

#[test]
fn floating_times_are_placed_in_the_calendars_zone_and_nothing_else_changes() {
    use super::super::edit::with_calendar_zone;
    let file = split(ZONED_FEED.as_bytes()).unwrap();
    let zone = file.zone.as_deref().unwrap();
    let standup = item_text(&file, "standup");
    let out = String::from_utf8(with_calendar_zone(standup.as_bytes(), zone).unwrap()).unwrap();
    for line in [
        "DTSTART;TZID=America/New_York:20261201T090000\r\n",
        "DTEND;TZID=America/New_York:20261201T093000\r\n",
        "EXDATE;TZID=America/New_York:20261203T090000,20261204T090000\r\n",
        "RECURRENCE-ID;TZID=America/New_York:20261205T090000\r\n",
        "DTSTART;TZID=America/New_York:20261205T110000\r\n",
        // The rule's end follows its start's frame: kept as written.
        "RRULE:FREQ=DAILY;UNTIL=20261210T090000\r\n",
        "SUMMARY:Standup (late)\r\n",
        "BEGIN:VTIMEZONE\r\n",
        "TZID:America/New_York\r\n",
    ] {
        assert!(out.contains(line), "{line:?} in {out}");
    }
    assert_eq!(out.matches("BEGIN:VTIMEZONE").count(), 1);
    // What is left is still one strict, safe item.
    assert!(safe_to_send(out.as_bytes()), "{out}");
    // All-day, UTC and zoned times are kept: nothing floating, nothing done.
    assert_eq!(
        with_calendar_zone(item_text(&file, "holiday").as_bytes(), zone),
        None
    );
    let call = item_text(&file, "call");
    assert_eq!(with_calendar_zone(call.as_bytes(), zone), None);
    // A zone WeMailIt does not know changes nothing.
    assert_eq!(with_calendar_zone(standup.as_bytes(), "Mars/Olympus"), None);
    assert_eq!(with_calendar_zone(standup.as_bytes(), "a:b"), None);
}

/// One item of a calendar in New York's zone (the zone itself is given to
/// [`with_calendar_zone`]), from its events.
fn new_york_item(events: &str) -> String {
    let out = super::super::edit::with_calendar_zone(
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{events}END:VCALENDAR\r\n").as_bytes(),
        "America/New_York",
    );
    out.map_or_else(String::new, |o| String::from_utf8(o).unwrap())
}

#[test]
fn exceptions_of_a_zoned_series_keep_its_zone() {
    // Code review F2: a London meeting in a New York calendar. Its
    // cancelled and moved occurrences are written without a zone, so they
    // are London times, and must stay so.
    let out = new_york_item(
        "BEGIN:VEVENT\r\nUID:m\r\nDTSTART;TZID=Europe/London:20261201T090000\r\n\
         RRULE:FREQ=DAILY\r\nEXDATE:20261203T090000\r\nRDATE:20261220T090000\r\n\
         END:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:20261205T090000\r\n\
         DTSTART;TZID=Europe/London:20261205T110000\r\nEND:VEVENT\r\n",
    );
    assert_eq!(out, "", "nothing to place: {out}");
    // An override whose own start floats is placed; its link to the zoned
    // series is not.
    let out = new_york_item(
        "BEGIN:VEVENT\r\nUID:m\r\nDTSTART;TZID=Europe/London:20261201T090000\r\n\
         RRULE:FREQ=DAILY\r\nEXDATE:20261203T090000\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:20261205T090000\r\n\
         DTSTART:20261205T110000\r\nEND:VEVENT\r\n",
    );
    for line in [
        "EXDATE:20261203T090000\r\n",
        "RECURRENCE-ID:20261205T090000\r\n",
        "DTSTART;TZID=America/New_York:20261205T110000\r\n",
        "DTSTART;TZID=Europe/London:20261201T090000\r\n",
    ] {
        assert!(out.contains(line), "{line:?} in {out}");
    }
}

#[test]
fn a_moved_occurrence_of_a_floating_series_keeps_its_link() {
    // The series floats (placed in the calendar's zone); the occurrence was
    // moved to a London time: its link follows the series, its own end
    // follows its own start.
    let out = new_york_item(
        "BEGIN:VEVENT\r\nUID:m\r\nDTSTART:20261201T090000\r\nRRULE:FREQ=DAILY\r\n\
         END:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:20261205T090000\r\n\
         DTSTART;TZID=Europe/London:20261205T140000\r\nDTEND:20261205T150000\r\n\
         END:VEVENT\r\n",
    );
    for line in [
        "DTSTART;TZID=America/New_York:20261201T090000\r\n",
        "RECURRENCE-ID;TZID=America/New_York:20261205T090000\r\n",
        "DTSTART;TZID=Europe/London:20261205T140000\r\n",
        "DTEND:20261205T150000\r\n",
    ] {
        assert!(out.contains(line), "{line:?} in {out}");
    }
    // An override alone (its series not in the feed) follows its own start.
    let out = new_york_item(
        "BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:20261205T090000\r\n\
         DTSTART:20261205T110000\r\nEND:VEVENT\r\n",
    );
    assert!(
        out.contains("RECURRENCE-ID;TZID=America/New_York:20261205T090000\r\n"),
        "{out}"
    );
}

#[test]
fn a_time_far_in_the_future_is_kept_as_written_and_stops_nothing() {
    // Security review F2: years near 9999 once stopped the reader.
    for year in ["9996", "9998", "9999", "1066", "2201"] {
        let out = new_york_item(&format!(
            "BEGIN:VEVENT\r\nUID:far\r\nDTSTART:{year}0101T090000\r\nEND:VEVENT\r\n"
        ));
        assert_eq!(out, "", "{year}");
    }
    for zone in ["Europe/Berlin", "Asia/Tokyo", "America/New_York"] {
        for year in [9_990, 9_996, 9_997, 9_998, 9_999, 10_000, 32_767, -5, 0] {
            // Never a panic; a year it cannot describe is `None`.
            let _ = super::super::edit::vtimezone(zone, year);
        }
    }
    // A feed with such an event is read, and its zone placed elsewhere.
    let feed = ZONED_FEED.replace(
        "SUMMARY:Holiday\r\n",
        "SUMMARY:Holiday\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:far\r\n\
         DTSTART:99990101T090000\r\n",
    );
    let file = split(feed.as_bytes()).unwrap();
    let zone = file.zone.as_deref().unwrap();
    for item in &file.items {
        let _ = super::super::edit::with_calendar_zone(&item.raw, zone);
    }
}

#[test]
fn the_calendars_zone_is_kept_as_the_zone_database_writes_it() {
    // Code review F9: if a name in another case is taken, it is stored as
    // the database writes it.
    let text = ZONED_FEED.replace("America/New_York", "america/new_york");
    if let Some(zone) = split(text.as_bytes()).unwrap().zone {
        assert_eq!(zone, "America/New_York");
    }
}
