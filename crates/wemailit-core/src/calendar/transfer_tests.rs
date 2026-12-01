//! The text work of copying an event to another calendar (decision 7).

use super::transfer::{copy_as_own, names_people, origin_note, resource_name};

const SERIES_WITH_PEOPLE: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Other//EN\r\n\
METHOD:REQUEST\r\n\
BEGIN:VEVENT\r\n\
UID:abc\r\n\
DTSTAMP:20260101T000000Z\r\n\
LAST-MODIFIED:20260101T000000Z\r\n\
SEQUENCE:4\r\n\
SUMMARY:Review\r\n\
DTSTART;TZID=Europe/Berlin:20261124T090000\r\n\
DTEND;TZID=Europe/Berlin:20261124T100000\r\n\
RRULE:FREQ=WEEKLY\r\n\
ORGANIZER;CN=Bo:mailto:bo@example.org\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:ada@example.org\r\n\
X-KEEP:yes\r\n\
BEGIN:VALARM\r\n\
ACTION:DISPLAY\r\n\
TRIGGER:-PT10M\r\n\
END:VALARM\r\n\
BEGIN:VALARM\r\n\
ACTION:EMAIL\r\n\
ATTENDEE:mailto:bo@example.org\r\n\
TRIGGER:-PT1H\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:abc\r\n\
RECURRENCE-ID;TZID=Europe/Berlin:20261201T090000\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Review (moved)\r\n\
DESCRIPTION:Room 2\r\n\
DTSTART;TZID=Europe/Berlin:20261201T110000\r\n\
DTEND;TZID=Europe/Berlin:20261201T120000\r\n\
ATTENDEE:mailto:ada@example.org\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[test]
fn a_copy_gets_a_new_identity_and_no_people() {
    let note = origin_note("Board\r\nX-EVIL:1", "ada@example.org", "2026-12-01", false);
    assert!(!note.contains('\n'));
    let out = copy_as_own(
        SERIES_WITH_PEOPLE.as_bytes(),
        "new-1",
        1_796_083_200,
        Some(&note),
    )
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    // Every event of the item (the series and its changed day) gets it.
    assert_eq!(text.matches("UID:new-1\r\n").count(), 2, "{text}");
    assert!(!text.contains("UID:abc"));
    for gone in ["ORGANIZER", "ATTENDEE", "ACTION:EMAIL", "METHOD:"] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
    for kept in [
        "RRULE:FREQ=WEEKLY\r\n",
        "RECURRENCE-ID;TZID=Europe/Berlin:20261201T090000\r\n",
        "X-KEEP:yes\r\n",
        "ACTION:DISPLAY\r\n",
        "SEQUENCE:0\r\n",
        "DTSTAMP:20261201T000000Z\r\n",
        "LAST-MODIFIED:20261201T000000Z\r\n",
        "PRODID:-//WeMailIt//WeMailIt Calendar//EN\r\n",
    ] {
        assert!(text.contains(kept), "{kept:?} missing: {text}");
    }
    // The note: on its own where there was none, after the notes else; one
    // line, the calendar's name made plain text.
    let unfolded = text.replace("\r\n ", "");
    assert!(
        unfolded.contains("DESCRIPTION:Copied by WeMailIt from the calendar \"Board X-EVIL:1\""),
        "{unfolded}"
    );
    assert!(unfolded.contains("DESCRIPTION:Room 2\\n\\nCopied by WeMailIt"));
    assert!(!names_people(text.as_bytes()));
    assert!(names_people(SERIES_WITH_PEOPLE.as_bytes()));
    // Without a note nothing is added to the notes.
    let plain = copy_as_own(SERIES_WITH_PEOPLE.as_bytes(), "new-2", 0, None).unwrap();
    let plain = String::from_utf8(plain).unwrap();
    assert!(!plain.contains("Copied by"));
    assert!(plain.contains("DESCRIPTION:Room 2\r\n"));
}

#[test]
fn a_copy_refuses_an_item_with_two_identities_or_none() {
    let two =
        SERIES_WITH_PEOPLE.replacen("UID:abc\r\nRECURRENCE-ID", "UID:other\r\nRECURRENCE-ID", 1);
    assert!(copy_as_own(two.as_bytes(), "n", 0, None).is_err());
    assert!(copy_as_own(b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n", "n", 0, None).is_err());
    assert!(copy_as_own(b"not a calendar", "n", 0, None).is_err());
}

#[test]
fn an_item_name_is_reused_only_when_plain() {
    assert_eq!(
        resource_name("/SOGo/dav/a/Calendar/work/abc-1.ics").as_deref(),
        Some("abc-1.ics")
    );
    assert_eq!(resource_name("/x/y%40z.ics").as_deref(), Some("y%40z.ics"));
    assert_eq!(resource_name("/x/.."), None);
    assert_eq!(resource_name("/x/a b.ics"), None);
    assert_eq!(resource_name(""), None);
}
