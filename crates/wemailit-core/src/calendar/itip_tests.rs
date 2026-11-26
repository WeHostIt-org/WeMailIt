#![allow(clippy::needless_raw_string_hashes)] // tests: fixtures

use std::fmt::Write as _;

use super::*;

const NOW: i64 = 1_795_000_000;

fn request(extra: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
         UID:abc@x\r\nDTSTAMP:20261102T080000Z\r\nSEQUENCE:3\r\nSUMMARY:Plan\\, review\r\n\
         DTSTART:20261125T140000Z\r\nDTEND:20261125T150000Z\r\n\
         ORGANIZER;CN=Bo:mailto:Bo@Example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org\r\n{extra}\
         END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

#[test]
fn a_request_reads_and_cleans() {
    let raw = request("COMMENT:hi\r\n");
    let inv = read(raw.as_bytes(), NOW).unwrap();
    assert_eq!(inv.method, Method::Request);
    assert_eq!(
        inv.key,
        crate::calendar::event::event_key(Some("abc@x"), None)
    );
    assert_eq!(inv.sequence, 3);
    assert_eq!(inv.stamp, Some(1_793_606_400));
    assert_eq!(inv.organizer.as_ref().unwrap().address, "bo@example.org");
    assert_eq!(inv.attendees.len(), 1);
    assert_eq!(inv.summary, "Plan, review");
    assert!(inv.indexed.is_some());
    assert!(inv.organizers_agree);
    assert_eq!(inv.everyone.len(), 1);
    let item = String::from_utf8(inv.item.unwrap()).unwrap();
    assert!(!item.contains("METHOD"));
    assert!(item.contains("ORGANIZER;CN=Bo:mailto:Bo@Example.org\r\n"));
}

#[test]
fn hostile_parts_are_not_read() {
    // No method, an unknown one, several UIDs, no event, too large, broken.
    let no_method = request("").replace("METHOD:REQUEST\r\n", "");
    let counter = request("").replace("METHOD:REQUEST", "METHOD:COUNTER");
    let two_uids = request("").replace(
        "END:VCALENDAR",
        "BEGIN:VEVENT\r\nUID:other\r\nDTSTART:20261125T140000Z\r\nEND:VEVENT\r\nEND:VCALENDAR",
    );
    let no_event = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n".to_owned();
    let huge = request(&format!("X-PAD:{}\r\n", "a".repeat(MAX_PART_BYTES)));
    let broken = request("").replace("END:VEVENT\r\n", "");
    for raw in [no_method, counter, two_uids, no_event, huge, broken] {
        assert!(read(raw.as_bytes(), NOW).is_none(), "{}", raw.len());
    }
    // Bytes that are not text, and a part that is not a calendar at all.
    assert!(read(&[0xff, 0xfe, 0x00, 0x13], NOW).is_none());
    assert!(read(b"", NOW).is_none());
    // A request whose organizer is no address: read, but no organizer.
    let odd = request("").replace("mailto:Bo@Example.org", "urn:x:\u{202e}gro.elpmaxe@ob");
    assert!(read(odd.as_bytes(), NOW).unwrap().organizer.is_none());
}

#[test]
fn only_calendar_parts_of_a_mail_are_taken_capped() {
    let cal = request("");
    let mut raw = String::from(
        "From: bo@example.org\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; \
         boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhello\r\n",
    );
    let part = format!("--b\r\nContent-Type: text/calendar; method=REQUEST\r\n\r\n{cal}\r\n");
    for _ in 0..6 {
        raw.push_str(&part);
    }
    raw.push_str(
        "--b\r\nContent-Type: application/octet-stream\r\n\r\nBEGIN:VCALENDAR\r\n--b--\r\n",
    );
    let parts = calendar_parts(raw.as_bytes());
    assert_eq!(parts.len(), MAX_PARTS);
    assert!(first_invitation(&parts, NOW).is_some());
    assert!(
        calendar_parts(b"not a mail").is_empty()
            || first_invitation(&calendar_parts(b"not a mail"), NOW).is_none()
    );
}

#[test]
fn versions_compare_as_itip_says() {
    assert!(is_newer((2, None), (1, Some(10))));
    assert!(is_newer((1, Some(11)), (1, Some(10))));
    assert!(!is_newer((1, Some(10)), (1, Some(10))));
    assert!(!is_newer((1, None), (1, Some(10))));
    assert!(!is_newer((0, Some(99)), (1, Some(10))));
}

#[test]
fn an_answer_is_written_only_into_the_accounts_line() {
    let item = cleaned_item(request("X-KEEP;Y=1:z\r\n").as_bytes(), NOW).unwrap();
    let out =
        String::from_utf8(with_answer(&item, "Me@Example.org", "ACCEPTED", true).unwrap()).unwrap();
    assert!(out.contains("ATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.org\r\n"));
    assert!(out.contains("ORGANIZER;CN=Bo;SCHEDULE-AGENT=CLIENT:mailto:Bo@Example.org\r\n"));
    assert!(out.contains("X-KEEP;Y=1:z\r\n"));
    // Not among the people invited ("You Answer As"): a line is added.
    let other =
        String::from_utf8(with_answer(&item, "alias@example.org", "TENTATIVE", false).unwrap())
            .unwrap();
    assert!(other
        .contains("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=TENTATIVE:mailto:alias@example.org\r\n"));
    assert!(!other.contains("SCHEDULE-AGENT"));
}

#[test]
fn a_reply_is_made_from_scratch_and_safe() {
    // A title and comment trying to add lines; a parameter trying to break out.
    let raw = request("").replace("SUMMARY:Plan\\, review", "SUMMARY:Evil\\nMETHOD:CANCEL");
    let r = reply(
        raw.as_bytes(),
        "me@example.org",
        "DECLINED",
        Some("no\r\nATTENDEE:mailto:x@y.z"),
        NOW,
    )
    .unwrap();
    assert_eq!(r.organizer, "bo@example.org");
    assert_eq!(r.organizer_name.as_deref(), Some("Bo"));
    let lines: Vec<&str> = r.text.split("\r\n").collect();
    assert_eq!(lines.iter().filter(|l| l.starts_with("METHOD:")).count(), 1);
    assert!(lines.contains(&"METHOD:REPLY"));
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("ATTENDEE")).count(),
        1
    );
    assert!(lines.contains(&"ATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org"));
    assert!(lines.contains(&"SEQUENCE:3"));
    assert!(lines.iter().all(|l| l.len() <= 75));
    // Only answers a person gives; an own address that is no address.
    assert!(reply(raw.as_bytes(), "me@example.org", "DELEGATED", None, NOW).is_none());
    assert!(reply(raw.as_bytes(), "not an address", "ACCEPTED", None, NOW).is_none());
    let no_org = request("").replace("ORGANIZER;CN=Bo:mailto:Bo@Example.org\r\n", "");
    assert!(reply(no_org.as_bytes(), "me@example.org", "ACCEPTED", None, NOW).is_none());
}

#[test]
fn nobody_told_marks_every_other_attendee() {
    let item = cleaned_item(
        request("ATTENDEE:mailto:cy@example.org\r\n").as_bytes(),
        NOW,
    )
    .unwrap();
    let out = String::from_utf8(without_scheduling(&item, "me@example.org").unwrap()).unwrap();
    assert!(out.contains("ATTENDEE;SCHEDULE-AGENT=NONE:mailto:cy@example.org\r\n"));
    assert!(out.contains("RSVP=TRUE:mailto:me@example.org\r\n"));
    assert!(!out.contains("SCHEDULE-AGENT=NONE;"));
}

#[test]
fn an_update_keeps_the_answer_unless_the_time_moved() {
    let copy = with_answer(
        &cleaned_item(request("").as_bytes(), NOW).unwrap(),
        "me@example.org",
        "ACCEPTED",
        true,
    )
    .unwrap();
    let newer = cleaned_item(
        request("").replace("SEQUENCE:3", "SEQUENCE:4").as_bytes(),
        NOW,
    )
    .unwrap();
    let key = crate::calendar::event::event_key(Some("abc@x"), None);
    let kept =
        String::from_utf8(updated_item(&copy, &newer, &key, "me@example.org", false).unwrap())
            .unwrap();
    assert!(kept.contains("SEQUENCE:4"));
    assert!(kept.contains("PARTSTAT=ACCEPTED:mailto:me@example.org"));
    assert!(kept.contains("SCHEDULE-AGENT=CLIENT"));
    let moved =
        String::from_utf8(updated_item(&copy, &newer, &key, "me@example.org", true).unwrap())
            .unwrap();
    assert!(moved.contains("PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org"));
    assert!(moved.contains("SCHEDULE-AGENT=CLIENT"));
}

#[test]
fn the_senders_reminders_are_never_stored() {
    // Sec 1: an invitation's alarms (a mail alarm to the sender's chosen
    // people among them) are dropped from the item stored.
    let alarms = "BEGIN:VALARM\r\nACTION:EMAIL\r\nATTENDEE:mailto:x@evil.example\r\n\
                  TRIGGER:-PT5M\r\nSUMMARY:x\r\nDESCRIPTION:x\r\nEND:VALARM\r\n\
                  BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT1M\r\nDESCRIPTION:x\r\n\
                  END:VALARM\r\n";
    let raw = request(alarms);
    let item = String::from_utf8(read(raw.as_bytes(), NOW).unwrap().item.unwrap()).unwrap();
    assert!(!item.contains("VALARM"));
    assert!(!item.contains("evil.example"));
    // On update the person's own reminder on the copy is kept, the
    // sender's new ones are not taken.
    let key = crate::calendar::event::event_key(Some("abc@x"), None);
    let own_alarm = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Mine\r\n\
                     END:VALARM\r\n";
    let copy = cleaned_item(request("").as_bytes(), NOW)
        .map(|c| {
            String::from_utf8(c)
                .unwrap()
                .replace("END:VEVENT", &format!("{own_alarm}END:VEVENT"))
                .into_bytes()
        })
        .unwrap();
    let newer = cleaned_item(
        request(alarms)
            .replace("SEQUENCE:3", "SEQUENCE:4")
            .as_bytes(),
        NOW,
    )
    .unwrap();
    let out =
        String::from_utf8(updated_item(&copy, &newer, &key, "me@example.org", false).unwrap())
            .unwrap();
    assert_eq!(out.matches("BEGIN:VALARM").count(), 1);
    assert!(out.contains("DESCRIPTION:Mine"));
    assert!(!out.contains("evil.example"));
}

#[test]
fn an_update_never_takes_the_answer_the_sender_wrote() {
    // Sec 6: the invitation says the person accepted; the copy was not
    // answered: the stored line is NEEDS-ACTION, asked again.
    let key = crate::calendar::event::event_key(Some("abc@x"), None);
    let copy = cleaned_item(request("").as_bytes(), NOW).unwrap();
    let forged = request("")
        .replace("SEQUENCE:3", "SEQUENCE:4")
        .replace("PARTSTAT=NEEDS-ACTION;RSVP=TRUE", "PARTSTAT=ACCEPTED");
    let newer = cleaned_item(forged.as_bytes(), NOW).unwrap();
    for moved in [false, true] {
        let out =
            String::from_utf8(updated_item(&copy, &newer, &key, "me@example.org", moved).unwrap())
                .unwrap();
        assert!(out.contains("PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org"));
        assert!(!out.contains("PARTSTAT=ACCEPTED"));
    }
}

#[test]
fn organizers_of_changed_days_must_agree() {
    // Sec 7: a changed day naming another organizer is flagged.
    let day = "END:VEVENT\r\nBEGIN:VEVENT\r\nUID:abc@x\r\nRECURRENCE-ID:20261202T140000Z\r\n\
               DTSTART:20261202T150000Z\r\nDTEND:20261202T160000Z\r\n\
               ORGANIZER:mailto:me@example.org\r\nATTENDEE:mailto:x@example.org\r\n";
    let raw = request("RRULE:FREQ=WEEKLY;COUNT=4\r\n").replacen(
        "END:VEVENT\r\n",
        &format!("{day}END:VEVENT\r\n"),
        1,
    );
    let inv = read(raw.as_bytes(), NOW).unwrap();
    assert!(!inv.organizers_agree);
    let same = raw.replace(
        "ORGANIZER:mailto:me@example.org",
        "ORGANIZER:mailto:bo@example.org",
    );
    assert!(read(same.as_bytes(), NOW).unwrap().organizers_agree);
}

#[test]
fn everyone_invited_is_read_beyond_the_first_hundred() {
    // CR 7: the account is the 150th person.
    let mut extra = String::new();
    for i in 0..149 {
        let _ = write!(extra, "ATTENDEE:mailto:p{i}@example.org\r\n");
    }
    let raw = request(&extra).replace(
        "ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org\r\n",
        "",
    );
    let raw = raw.replace(
        "END:VEVENT",
        "ATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org\r\nEND:VEVENT",
    );
    let inv = read(raw.as_bytes(), NOW).unwrap();
    assert_eq!(inv.attendees.len(), crate::calendar::MAX_ATTENDEES);
    assert_eq!(inv.attendee_count, 150);
    assert!(inv
        .everyone
        .iter()
        .any(|(a, p)| a == "me@example.org" && p == "DECLINED"));
    // The index keeps the answer too: declined is hidden, the own answer known.
    let item = inv.item.unwrap();
    let ev = index_of_main(&item);
    let mine = ["me@example.org".to_owned()];
    assert!(ev.declined_by(&mine));
    assert!(ev.answer_codes().len() >= 150);
}

fn index_of_main(raw: &[u8]) -> Indexed {
    let rows = index_rows(raw).unwrap();
    serde_json::from_str(&rows[0].data).unwrap()
}

#[test]
fn a_reply_without_times_reads_and_ours_round_trips() {
    // CR 3: RFC 5546 lets a REPLY and a CANCEL leave DTSTART out.
    let bare = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n\
                UID:abc@x\r\nDTSTAMP:20261102T080000Z\r\nSEQUENCE:3\r\n\
                ORGANIZER:mailto:bo@example.org\r\n\
                ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let inv = read(bare.as_bytes(), NOW).unwrap();
    assert_eq!(inv.method, Method::Reply);
    assert!(inv.indexed.is_none());
    let cancel = bare
        .replace("METHOD:REPLY", "METHOD:CANCEL")
        .replace("ATTENDEE;PARTSTAT=ACCEPTED", "ATTENDEE");
    assert_eq!(read(cancel.as_bytes(), NOW).unwrap().method, Method::Cancel);
    // A request still needs its times.
    let req = bare.replace("METHOD:REPLY", "METHOD:REQUEST");
    assert!(read(req.as_bytes(), NOW).is_none());
    // WeMailIt's own reply reads as a reply, with its times.
    let ours = reply(
        request("").as_bytes(),
        "me@example.org",
        "TENTATIVE",
        None,
        NOW,
    )
    .unwrap();
    assert!(ours.text.contains("DTSTART:20261125T140000Z\r\n"));
    let back = read(ours.text.as_bytes(), NOW).unwrap();
    assert_eq!(back.method, Method::Reply);
    assert_eq!(back.attendees[0].address, "me@example.org");
    assert_eq!(back.attendees[0].answer, "TENTATIVE");
    assert!(back.indexed.is_some());
}

#[test]
fn a_reply_to_one_day_names_that_day() {
    let raw = request("").replace(
        "DTSTART:20261125T140000Z",
        "RECURRENCE-ID;TZID=Europe/Berlin:20261125T150000\r\nDTSTART:20261125T140000Z",
    );
    let r = reply(raw.as_bytes(), "me@example.org", "ACCEPTED", None, NOW).unwrap();
    assert!(r
        .text
        .contains("RECURRENCE-ID;TZID=Europe/Berlin:20261125T150000\r\n"));
    assert!(r.text.contains("BEGIN:VTIMEZONE"));
    // An all-day event's reply gives dates.
    let day = request("")
        .replace("DTSTART:20261125T140000Z", "DTSTART;VALUE=DATE:20261125")
        .replace("DTEND:20261125T150000Z", "DTEND;VALUE=DATE:20261126");
    let r = reply(day.as_bytes(), "me@example.org", "ACCEPTED", None, NOW).unwrap();
    assert!(r.text.contains("DTSTART;VALUE=DATE:20261125\r\n"));
    assert!(r.text.contains("DTEND;VALUE=DATE:20261126\r\n"));
}

#[test]
fn cancellations_compare_sequence_then_stamp() {
    // Sec 10: the same SEQUENCE and an older DTSTAMP does not apply.
    assert!(cancel_applies((2, None), (1, Some(10))));
    assert!(cancel_applies((1, Some(10)), (1, Some(10))));
    assert!(cancel_applies((1, Some(11)), (1, Some(10))));
    assert!(!cancel_applies((1, Some(9)), (1, Some(10))));
    assert!(!cancel_applies((1, None), (1, Some(10))));
    assert!(cancel_applies((1, None), (1, None)));
    assert!(!cancel_applies((0, Some(99)), (1, Some(10))));
}

#[test]
fn asking_again_sets_rsvp() {
    let item = cleaned_item(request("").as_bytes(), NOW).unwrap();
    let out =
        String::from_utf8(with_answer(&item, "me@example.org", "NEEDS-ACTION", false).unwrap())
            .unwrap();
    assert!(out.contains("PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.org"));
    let out = String::from_utf8(with_answer(&item, "me@example.org", "DECLINED", false).unwrap())
        .unwrap();
    assert!(out.contains("ATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org"));
}

#[test]
fn a_mail_says_whether_it_holds_an_invitation() {
    let mail = format!(
        "From: bo@example.org\r\nMIME-Version: 1.0\r\nContent-Type: text/calendar; \
         method=REQUEST\r\n\r\n{}",
        request("")
    );
    assert!(has_invitation(mail.as_bytes()));
    assert!(!has_invitation(b"From: bo@example.org\r\n\r\nhello\r\n"));
}
