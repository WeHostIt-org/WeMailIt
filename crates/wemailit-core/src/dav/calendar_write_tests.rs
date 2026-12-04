//! Calendar round two against the DAV fake (shaped like SOGo: no `ETag` in
//! a `PUT` answer when `put_etag` is off): new, changed and deleted events,
//! one occurrence or the series, conflicts, read-only calendars, meetings,
//! Recently Deleted, settings and reminders.

#![allow(
    clippy::assert_is_empty,
    clippy::bool_assert_comparison,
    clippy::needless_pass_by_value,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::field_reassign_with_default
)] // tests: plain asserts and fixtures

use super::*;
use crate::calendar::edit::{EditScope, EventFields, NotEditable, Repeat};
use crate::calendar::write::{
    CalendarSettings, EventDelete, EventEditor, EventRestoreOutcome, EventWrite, ReminderAction,
};
use crate::calendar::EventQuery;
use crate::model::CalendarEventId;

/// A series made elsewhere: weekly on Mondays at 09:00 Berlin, one day
/// left out and one changed, with lines WeMailIt does not know.
const SERIES: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Inverse inc.//SOGo 5.0//EN\r\n\
BEGIN:VEVENT\r\n\
UID:standup-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Standup\r\n\
DTSTART;TZID=Europe/Berlin:20261019T090000\r\n\
DTEND;TZID=Europe/Berlin:20261019T091500\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\n\
EXDATE;TZID=Europe/Berlin:20261102T090000\r\n\
X-SOGO-COMPONENT-CREATED-BY:someone\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:standup-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000\r\n\
SUMMARY:Standup (late)\r\n\
DTSTART;TZID=Europe/Berlin:20261109T100000\r\n\
DTEND;TZID=Europe/Berlin:20261109T101500\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// A meeting someone else organizes.
const MEETING: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:meeting-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Board meeting\r\n\
DTSTART:20261126T140000Z\r\n\
DTEND:20261126T150000Z\r\n\
ORGANIZER:mailto:boss@example.org\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:someone@example.org\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// An event with a reminder 15 minutes before.
const REMINDED: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:dentist-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Dentist\r\n\
DTSTART:20261127T080000Z\r\n\
DTEND:20261127T090000Z\r\n\
BEGIN:VALARM\r\n\
ACTION:DISPLAY\r\n\
DESCRIPTION:Reminder\r\n\
TRIGGER:-PT15M\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// 2026-11-01T00:00:00Z and a month after.
const NOV: (i64, i64) = (1_793_491_200, 1_796_083_200);

fn code(e: crate::error::MailError) -> ErrorCode {
    e.code
}

struct Cals {
    work_path: String,
    team_path: String,
    work: DavCollectionId,
    team: DavCollectionId,
}

/// Work (writable, with `items`) and Team (read-only, shown) after a sync.
async fn cals(env: &Env, items: &[(&str, &[u8])]) -> Cals {
    let work_path = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team_path = env.dav.add_collection(DavKind::Calendar, "team", "Team");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team_path)
            .unwrap()
            .read_only = true;
    });
    for (name, body) in items {
        env.dav.put_item(&work_path, name, body);
    }
    env.dav.put_item(&team_path, "holiday.ics", REMINDED);
    sync_calendars_now(env).await;
    let list = env.handle.calendars().await.unwrap();
    let id = |name: &str| {
        list.accounts[0]
            .calendars
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .id
    };
    let team = id("Team");
    env.handle.set_calendar_shown(team, true).await.unwrap();
    sync_calendars_now(env).await;
    Cals {
        work: id("Work"),
        team,
        work_path,
        team_path,
    }
}

/// The event (and occurrence key) whose title is `summary`, in November.
async fn find(env: &Env, summary: &str) -> Vec<(CalendarEventId, i64)> {
    let range = env
        .handle
        .calendar_events(EventQuery {
            from: NOV.0,
            to: NOV.1,
            time_zone: "Europe/Berlin".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    range
        .occurrences
        .iter()
        .filter(|o| o.summary == summary)
        .map(|o| {
            let frame = o.key.split_once('@').unwrap().1.parse().unwrap();
            (o.event, frame)
        })
        .collect()
}

fn on_server(env: &Env, path: &str, name: &str) -> Option<String> {
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|c| c.path == path)
            .unwrap()
            .items
            .get(name)
            .map(|(_, body)| String::from_utf8(body.clone()).unwrap())
    })
}

fn writes(env: &Env) -> Vec<crate::dav::fake::Logged> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| matches!(l.method.as_str(), "PUT" | "DELETE"))
        .collect()
}

fn new_fields() -> EventFields {
    EventFields {
        summary: "Planning".into(),
        start_date: "2026-11-25".into(),
        start_time: "10:00".into(),
        end_date: "2026-11-25".into(),
        end_time: "11:30".into(),
        start_zone: Some("Europe/Berlin".into()),
        end_zone: Some("Europe/Berlin".into()),
        reminder: Some(15),
        ..EventFields::default()
    }
}

fn saved(w: EventWrite) -> EventEditor {
    match w {
        EventWrite::Saved {
            kept: true,
            editor: Some(e),
            ..
        } => *e,
        other => panic!("not saved: {other:?}"),
    }
}

async fn open(env: &Env, id: CalendarEventId, occurrence: Option<i64>) -> (EventFields, String) {
    let e = env
        .handle
        .calendar_event_editor(id, occurrence)
        .await
        .unwrap();
    assert_eq!(e.not_editable, None, "{e:?}");
    (e.fields.unwrap(), e.revision.unwrap())
}

#[tokio::test]
async fn a_new_event_is_written_only_where_nothing_is_and_read_back() {
    let env = env(DavState::default()).await;
    // SOGo sends no ETag with a PUT answer: the item is fetched again.
    env.dav.with(|s| s.put_etag = false);
    let c = cals(&env, &[]).await;
    env.dav.clear_log();
    let editor = saved(
        env.handle
            .create_calendar_event(
                c.work,
                new_fields(),
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(editor.fields.as_ref().unwrap(), &new_fields());
    assert!(editor.revision.is_some());
    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    let name = puts[0].path.strip_prefix(&c.work_path).unwrap().to_owned();
    assert!(name.ends_with(".ics"), "{name}");
    let body = on_server(&env, &c.work_path, &name).unwrap();
    for line in [
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:",
        "TZID:Europe/Berlin\r\n",
        "DTSTART;TZID=Europe/Berlin:20261125T100000\r\n",
        "DTEND;TZID=Europe/Berlin:20261125T113000\r\n",
        "TRIGGER:-PT15M\r\n",
        "SEQUENCE:0\r\n",
    ] {
        assert!(body.contains(line), "{line:?} missing: {body}");
    }
    assert_eq!(find(&env, "Planning").await.len(), 1);
    // A read-only calendar is refused before anything is written.
    env.dav.clear_log();
    assert_eq!(
        env.handle
            .create_calendar_event(
                c.team,
                new_fields(),
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    // Field problems write nothing either.
    let mut bad = new_fields();
    bad.summary = "x\r\nATTENDEE:mailto:evil@example.org".into();
    assert!(matches!(
        env.handle.create_calendar_event(c.work, bad, crate::calendar::meeting::SendGate::unlimited()).await.unwrap(),
        EventWrite::Invalid(p) if p.iter().any(|p| p.code == "control_characters")
    ));
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn an_edit_changes_only_its_lines_against_the_stored_version() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (series, _) = find(&env, "Standup").await[0];
    let (base, revision) = open(&env, series, None).await;
    let mut fields = base.clone();
    fields.location = "Room 4".into();
    env.dav.clear_log();
    let editor = saved(
        env.handle
            .update_calendar_event(
                series,
                None,
                revision.clone(),
                base.clone(),
                fields,
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(editor.fields.unwrap().location, "Room 4");
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_match.as_deref(), Some(revision.as_str()));
    let body = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(body.contains("LOCATION:Room 4\r\n"));
    assert!(body.contains("X-SOGO-COMPONENT-CREATED-BY:someone\r\n"));
    assert!(body.contains("SUMMARY:Standup (late)\r\n"));
    assert!(body.contains("EXDATE;TZID=Europe/Berlin:20261102T090000\r\n"));
    // The old revision again: changed elsewhere, nothing written.
    env.dav.clear_log();
    let again = env
        .handle
        .update_calendar_event(
            series,
            None,
            revision,
            base.clone(),
            base,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(matches!(again, EventWrite::Changed(Some(_))), "{again:?}");
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_change_on_the_server_is_never_written_over() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (series, _) = find(&env, "Standup").await[0];
    let (base, revision) = open(&env, series, None).await;
    // Someone changes it on the server (no sync here since).
    let theirs = String::from_utf8(SERIES.to_vec()).unwrap().replacen(
        "SUMMARY:Standup\r\n",
        "SUMMARY:Daily sync\r\n",
        1,
    );
    env.dav
        .put_item(&c.work_path, "standup.ics", theirs.as_bytes());
    let mut mine = base.clone();
    mine.summary = "Mine".into();
    let answer = env
        .handle
        .update_calendar_event(
            series,
            None,
            revision,
            base,
            mine,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    let EventWrite::Changed(Some(current)) = answer else {
        panic!("not changed: {answer:?}");
    };
    assert_eq!(current.fields.as_ref().unwrap().summary, "Daily sync");
    let body = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(body.contains("SUMMARY:Daily sync\r\n"));
    assert!(!body.contains("Mine"));
    // Save Mine Over It: against the version now there.
    let mut mine = current.fields.clone().unwrap();
    mine.summary = "Mine".into();
    saved(
        env.handle
            .update_calendar_event(
                series,
                None,
                current.revision.clone().unwrap(),
                current.fields.clone().unwrap(),
                mine,
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .unwrap(),
    );
    assert!(on_server(&env, &c.work_path, "standup.ics")
        .unwrap()
        .contains("SUMMARY:Mine\r\n"));
}

#[tokio::test]
async fn one_occurrence_is_changed_or_left_out_and_the_series_kept() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let occs = find(&env, "Standup").await;
    let (series, _) = occs[0];
    // 2026-11-16 09:00 Berlin, in the series' frame.
    let nov16 = occs
        .iter()
        .map(|(_, k)| *k)
        .find(|k| crate::calendar::time::date_text(k.div_euclid(86_400)) == "2026-11-16")
        .unwrap();
    let editor = env
        .handle
        .calendar_event_editor(series, Some(nov16))
        .await
        .unwrap();
    assert_eq!(editor.scope, EditScope::Occurrence);
    assert!(editor.locked.contains(&"repeat"));
    let base = editor.fields.clone().unwrap();
    let mut fields = base.clone();
    fields.start_time = "11:00".into();
    fields.end_time = "11:15".into();
    let after = saved(
        env.handle
            .update_calendar_event(
                series,
                Some(nov16),
                editor.revision.unwrap(),
                base,
                fields,
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(after.scope, EditScope::Occurrence);
    assert_eq!(after.series_event, Some(series));
    let body = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(body.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261116T090000\r\n"));
    assert!(body.contains("DTSTART;TZID=Europe/Berlin:20261116T110000\r\n"));
    // A day that is not the series' is refused.
    let (_, revision) = open(&env, series, None).await;
    assert_eq!(
        env.handle
            .delete_calendar_event(
                series,
                Some(nov16 + 3600),
                false,
                revision,
                true,
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code)
            .err()
            .is_some(),
        true
    );
    // Leaving out 2026-11-23: an EXDATE, no copy kept, the item stays.
    let nov23 = nov16 + 7 * 86_400;
    let (_, revision) = open(&env, series, None).await;
    let gone = env
        .handle
        .delete_calendar_event(
            series,
            Some(nov23),
            false,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(
        gone,
        EventDelete::Deleted {
            copy: None,
            whole: false
        }
    );
    let body = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(body.contains("EXDATE;TZID=Europe/Berlin:20261123T090000\r\n"));
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn deleting_a_whole_event_keeps_a_copy_first_and_restore_puts_it_back() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (series, _) = find(&env, "Standup").await[0];
    let (_, revision) = open(&env, series, None).await;
    env.dav.clear_log();
    let answer = env
        .handle
        .delete_calendar_event(
            series,
            None,
            true,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    let EventDelete::Deleted {
        copy: Some(copy),
        whole: true,
    } = answer
    else {
        panic!("not deleted: {answer:?}");
    };
    let deletes = writes(&env);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].method, "DELETE");
    assert!(deletes[0].if_match.is_some());
    assert!(on_server(&env, &c.work_path, "standup.ics").is_none());
    assert!(find(&env, "Standup").await.is_empty());
    let listed = env.handle.deleted_calendar_events().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].summary, "Standup");
    assert_eq!(listed[0].calendar_name, "Work");
    let restored = env
        .handle
        .restore_calendar_events(
            vec![copy],
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(matches!(
        restored[0].outcome,
        EventRestoreOutcome::Restored(Some(_))
    ));
    assert_eq!(
        on_server(&env, &c.work_path, "standup.ics")
            .unwrap()
            .as_bytes(),
        SERIES
    );
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn meetings_and_read_only_events_are_not_changed() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("meeting.ics", MEETING)]).await;
    let (meeting, _) = find(&env, "Board meeting").await[0];
    let editor = env
        .handle
        .calendar_event_editor(meeting, None)
        .await
        .unwrap();
    assert_eq!(editor.not_editable, Some(NotEditable::Meeting));
    assert!(editor.fields.is_none());
    let (holiday, _) = find(&env, "Dentist").await[0];
    let editor = env
        .handle
        .calendar_event_editor(holiday, None)
        .await
        .unwrap();
    assert_eq!(editor.not_editable, Some(NotEditable::ReadOnlyCalendar));
    assert_eq!(editor.calendar, c.team);
    env.dav.clear_log();
    // Round three: someone else's meeting can be deleted (whole), but
    // never over a newer version; a read-only calendar never.
    assert!(matches!(
        env.handle
            .delete_calendar_event(
                meeting,
                None,
                true,
                "\"r\"".into(),
                true,
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .unwrap(),
        EventDelete::Changed(_)
    ));
    assert_eq!(
        env.handle
            .delete_calendar_event(
                holiday,
                None,
                true,
                "\"r\"".into(),
                true,
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    for id in [meeting, holiday] {
        assert_eq!(
            env.handle
                .update_calendar_event(
                    id,
                    None,
                    "\"r\"".into(),
                    new_fields(),
                    new_fields(),
                    crate::calendar::meeting::SendGate::unlimited()
                )
                .await
                .map(drop)
                .map_err(code)
                .err()
                .is_some(),
            true
        );
    }
    assert!(writes(&env).is_empty());
    assert!(on_server(&env, &c.team_path, "holiday.ics").is_some());
}

#[tokio::test]
async fn reminders_are_due_dismissed_and_snoozed() {
    let env = env(DavState::default()).await;
    // Tomorrow at the next whole hour (the poll leaves out what has ended).
    let start = (now() / 3600 + 25) * 3600;
    let at = |t: &str| {
        String::from_utf8(REMINDED.to_vec())
            .unwrap()
            .replace(
                "DTSTART:20261127T080000Z",
                &format!("DTSTART:{}", crate::dav::xml::ical_utc(start)),
            )
            .replace(
                "DTEND:20261127T090000Z",
                &format!("DTEND:{}", crate::dav::xml::ical_utc(start + 3600)),
            )
            .replace("dentist-1", &format!("{t}-1"))
    };
    // The same appointment in Work (writable) and in Team, a read-only
    // (shared) calendar, which does not remind.
    let checkup = at("checkup").replace("Dentist", "Checkup");
    let c = cals(&env, &[("checkup.ics", checkup.as_bytes())]).await;
    env.dav
        .put_item(&c.team_path, "dentist.ics", at("dentist").as_bytes());
    sync_calendars_now(&env).await;
    let due = start - 15 * 60;
    let reminders = env
        .handle
        .calendar_reminders(due - 600, due + 600, "Europe/Berlin".into())
        .await
        .unwrap();
    assert_eq!(reminders.len(), 1, "{reminders:?}");
    let checkup = reminders[0].event;
    let occurrence = reminders[0].occurrence;
    assert_eq!(reminders[0].summary, "Checkup");
    assert_eq!(reminders[0].alarm_at, due);
    assert_eq!(reminders[0].start, start);
    assert_eq!(reminders[0].calendar_name, "Work");
    env.handle
        .set_reminder_state(checkup, occurrence, ReminderAction::Dismiss)
        .await
        .unwrap();
    assert!(env
        .handle
        .calendar_reminders(due - 600, due + 600, "Europe/Berlin".into())
        .await
        .unwrap()
        .is_empty());
    // Snoozed: due again when the snooze ends.
    let until = now() + 3 * 86_400;
    env.handle
        .set_reminder_state(checkup, occurrence, ReminderAction::Snooze(until))
        .await
        .unwrap();
    let snoozed = env
        .handle
        .calendar_reminders(until - 60, until + 60, "Europe/Berlin".into())
        .await
        .unwrap();
    assert_eq!(snoozed.len(), 1, "{snoozed:?}");
    assert!(snoozed[0].snoozed);
    assert_eq!(snoozed[0].alarm_at, until);
    // Not one of the event's occurrences.
    assert_eq!(
        env.handle
            .set_reminder_state(checkup, occurrence + 1, ReminderAction::Dismiss)
            .await
            .map_err(code),
        Err(ErrorCode::InvalidInput)
    );
    // A window longer than eight days is refused.
    assert!(env
        .handle
        .calendar_reminders(0, 30 * 86_400, "Europe/Berlin".into())
        .await
        .is_err());
}

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[tokio::test]
async fn reminders_of_ended_occurrences_never_crowd_out_the_one_due() {
    let env = env(DavState::default()).await;
    // Every half hour for the last week (48 daily series: more than the 200
    // reminders a poll answers), ten minutes each, a reminder five minutes
    // before; and an event without a reminder.
    let first = (now() / 1800) * 1800 - 7 * 86_400 + 900;
    let mut items: Vec<(String, Vec<u8>)> = (0..48)
        .map(|n| {
            let start = first + n * 1800;
            let body = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\n\
                 UID:busy-{n}\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:Busy\r\nDTSTART:{}\r\n\
                 DTEND:{}\r\nRRULE:FREQ=DAILY\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\n\
                 TRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                crate::dav::xml::ical_utc(start),
                crate::dav::xml::ical_utc(start + 600),
            );
            (format!("busy-{n}.ics"), body.into_bytes())
        })
        .collect();
    let quiet = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:quiet-1\r\n\
         DTSTAMP:20260101T000000Z\r\nSUMMARY:Quiet\r\nDTSTART:{}\r\nDTEND:{}\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        crate::dav::xml::ical_utc(now() + 600),
        crate::dav::xml::ical_utc(now() + 1200),
    );
    items.push(("quiet.ics".to_owned(), quiet.into_bytes()));
    let refs: Vec<(&str, &[u8])> = items
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    cals(&env, &refs).await;
    let t = now();
    let reminders = env
        .handle
        .calendar_reminders(t - 7 * 86_400 + 60, t + 1800, "UTC".into())
        .await
        .unwrap();
    assert!(!reminders.is_empty());
    assert!(reminders.len() <= 3, "{reminders:?}");
    for r in &reminders {
        assert_eq!(r.summary, "Busy");
        assert!(r.end > t - 5, "{r:?}");
    }
    // The next one is there.
    let next = (first..)
        .step_by(1800)
        .find(|s| *s > t + 5 && s - 300 < t + 1800)
        .unwrap();
    assert!(
        reminders.iter().any(|r| r.start == next),
        "{next}: {reminders:?}"
    );
    // Newest first.
    assert!(reminders.windows(2).all(|w| w[0].alarm_at >= w[1].alarm_at));
}

#[tokio::test]
async fn a_changed_day_is_edited_as_its_own_event() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let occs = find(&env, "Standup").await;
    let (series, _) = occs[0];
    let (late, _) = find(&env, "Standup (late)").await[0];
    let nov16 = occs
        .iter()
        .map(|(_, k)| *k)
        .find(|k| crate::calendar::time::date_text(k.div_euclid(86_400)) == "2026-11-16")
        .unwrap();
    // 2026-11-09 was changed on its own: opening that day of the series
    // opens its own event.
    let day = env
        .handle
        .calendar_event_editor(series, Some(nov16 - 7 * 86_400))
        .await
        .unwrap();
    assert_eq!(day.event, late);
    assert_eq!(day.scope, EditScope::Occurrence);
    assert_eq!(day.occurrence, None);
    assert_eq!(day.series_event, Some(series));
    assert_eq!(day.fields.unwrap().summary, "Standup (late)");
    // 2026-11-16 opened as a day of the series, then changed on its own
    // elsewhere: the save is not written, the answer is that day's own
    // event (never the series).
    let editor = env
        .handle
        .calendar_event_editor(series, Some(nov16))
        .await
        .unwrap();
    assert_eq!(editor.event, series);
    let theirs = String::from_utf8(SERIES.to_vec()).unwrap().replace(
        "END:VCALENDAR\r\n",
        "BEGIN:VEVENT\r\nUID:standup-1\r\nDTSTAMP:20260101T000000Z\r\n\
         RECURRENCE-ID;TZID=Europe/Berlin:20261116T090000\r\nSUMMARY:Standup (elsewhere)\r\n\
         DTSTART;TZID=Europe/Berlin:20261116T120000\r\nDTEND;TZID=Europe/Berlin:20261116T121500\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    env.dav
        .put_item(&c.work_path, "standup.ics", theirs.as_bytes());
    let base = editor.fields.clone().unwrap();
    let mut mine = base.clone();
    mine.summary = "Mine".into();
    env.dav.clear_log();
    let answer = env
        .handle
        .update_calendar_event(
            series,
            Some(nov16),
            editor.revision.unwrap(),
            base,
            mine,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    let EventWrite::Changed(Some(now_there)) = answer else {
        panic!("not changed: {answer:?}");
    };
    assert_eq!(now_there.scope, EditScope::Occurrence);
    assert_ne!(now_there.event, series);
    assert_eq!(now_there.series_event, Some(series));
    assert_eq!(now_there.occurrence, None);
    assert_eq!(now_there.fields.unwrap().summary, "Standup (elsewhere)");
    assert!(!on_server(&env, &c.work_path, "standup.ics")
        .unwrap()
        .contains("Mine"));
    // The same day with the series' revision now: the same answer.
    let (_, revision) = open(&env, series, None).await;
    let again = env
        .handle
        .delete_calendar_event(
            series,
            Some(nov16),
            false,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(&again, EventDelete::Changed(Some(e)) if e.scope == EditScope::Occurrence && e.event != series),
        "{again:?}"
    );
}

#[tokio::test]
async fn deleting_a_changed_day_keeps_it_to_restore_as_its_own_event() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (late, _) = find(&env, "Standup (late)").await[0];
    let (_, revision) = open(&env, late, None).await;
    env.dav.clear_log();
    let answer = env
        .handle
        .delete_calendar_event(
            late,
            None,
            false,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    let EventDelete::Deleted {
        copy: Some(copy),
        whole: false,
    } = answer
    else {
        panic!("not deleted: {answer:?}");
    };
    // The series leaves that day out; nothing else is written.
    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    let body = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(body.contains("EXDATE;TZID=Europe/Berlin:20261109T090000\r\n"));
    assert!(!body.contains("Standup (late)"));
    assert!(find(&env, "Standup (late)").await.is_empty());
    let listed = env.handle.deleted_calendar_events().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].summary, "Standup (late)");
    // Restored: an event of its own at a new address, with its own time.
    env.dav.clear_log();
    let restored = env
        .handle
        .restore_calendar_events(
            vec![copy],
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(restored[0].outcome, EventRestoreOutcome::Restored(Some(_))),
        "{restored:?}"
    );
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    let name = puts[0].path.strip_prefix(&c.work_path).unwrap().to_owned();
    assert_ne!(name, "standup.ics");
    let item = on_server(&env, &c.work_path, &name).unwrap();
    assert!(item.contains("DTSTART;TZID=Europe/Berlin:20261109T100000\r\n"));
    assert!(!item.contains("RECURRENCE-ID"));
    assert_eq!(find(&env, "Standup (late)").await.len(), 1);
    // The series is as it was left.
    assert!(on_server(&env, &c.work_path, "standup.ics")
        .unwrap()
        .contains("EXDATE;TZID=Europe/Berlin:20261109T090000\r\n"));
}

/// Deletes the changed day `late` while the series item at `series_path`
/// answers every write with `500`; the copy kept.
async fn delete_without_answer(env: &Env, late: CalendarEventId, series_path: &str) -> i64 {
    let (_, revision) = open(env, late, None).await;
    env.dav
        .canned("PUT", series_path, crate::dav::fake::Canned::status(500));
    let answer = env
        .handle
        .delete_calendar_event(
            late,
            None,
            false,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    env.dav.with(|s| s.canned.clear());
    let EventDelete::Unavailable {
        copy: Some(copy),
        whole: false,
    } = answer
    else {
        panic!("not unavailable: {answer:?}");
    };
    copy
}

#[tokio::test]
async fn a_changed_day_whose_delete_got_no_answer_is_never_put_back_twice() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (late, _) = find(&env, "Standup (late)").await[0];
    let series_path = format!("{}standup.ics", c.work_path);
    // The delete did not happen: the day is still in the series, so the
    // copy is not put back (no duplicate) and is dropped.
    let copy = delete_without_answer(&env, late, &series_path).await;
    assert!(on_server(&env, &c.work_path, "standup.ics")
        .unwrap()
        .contains("SUMMARY:Standup (late)\r\n"));
    env.dav.clear_log();
    let restored = env
        .handle
        .restore_calendar_events(
            vec![copy],
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(restored[0].outcome, EventRestoreOutcome::Exists),
        "{restored:?}"
    );
    assert!(writes(&env).is_empty(), "{:?}", writes(&env));
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    assert_eq!(find(&env, "Standup (late)").await.len(), 1);
    // The delete did happen, only its answer was lost: the copy goes back.
    let copy = delete_without_answer(&env, late, &series_path).await;
    let mut gone = String::from_utf8(SERIES.to_vec()).unwrap();
    let day = gone
        .find("BEGIN:VEVENT\r\nUID:standup-1\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID")
        .unwrap();
    let end = gone.rfind("END:VEVENT\r\n").unwrap() + "END:VEVENT\r\n".len();
    gone.replace_range(day..end, "");
    let gone = gone.replace(
        "EXDATE;TZID=Europe/Berlin:20261102T090000\r\n",
        "EXDATE;TZID=Europe/Berlin:20261102T090000\r\nEXDATE;TZID=Europe/Berlin:20261109T090000\r\n",
    );
    env.dav
        .put_item(&c.work_path, "standup.ics", gone.as_bytes());
    env.dav.clear_log();
    let restored = env
        .handle
        .restore_calendar_events(
            vec![copy],
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(restored[0].outcome, EventRestoreOutcome::Restored(_)),
        "{restored:?}"
    );
    let puts = writes(&env);
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    assert_ne!(puts[0].path, series_path);
}

#[tokio::test]
async fn a_changed_day_stored_alone_is_an_event_of_its_own() {
    let env = env(DavState::default()).await;
    // One day of someone's series, without the series.
    let alone: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\n\
UID:alone-1\r\nDTSTAMP:20260101T000000Z\r\nRECURRENCE-ID:20261110T090000Z\r\n\
SUMMARY:Alone\r\nDTSTART:20261110T100000Z\r\nDTEND:20261110T110000Z\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";
    let c = cals(&env, &[("alone.ics", alone)]).await;
    let (id, _) = find(&env, "Alone").await[0];
    let editor = env.handle.calendar_event_editor(id, None).await.unwrap();
    assert_eq!(editor.not_editable, None, "{editor:?}");
    assert_eq!(editor.event, id);
    assert_eq!(editor.occurrence, None);
    let revision = editor.revision.unwrap();
    env.dav.clear_log();
    let answer = env
        .handle
        .delete_calendar_event(
            id,
            None,
            false,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            EventDelete::Deleted {
                copy: Some(_),
                whole: true
            }
        ),
        "{answer:?}"
    );
    let deletes = writes(&env);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].method, "DELETE");
    assert!(on_server(&env, &c.work_path, "alone.ics").is_none());
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_copy_is_put_back_only_inside_its_own_calendar() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (series, _) = find(&env, "Standup").await[0];
    let (_, revision) = open(&env, series, None).await;
    let EventDelete::Deleted {
        copy: Some(copy), ..
    } = env
        .handle
        .delete_calendar_event(
            series,
            None,
            true,
            revision,
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap()
    else {
        panic!("not deleted");
    };
    // Its place moved to another calendar (as a damaged store could).
    let elsewhere = format!("{}standup.ics", c.team_path);
    env.scope
        .db_for_tests()
        .call(move |s| s.set_deleted_event_href(copy, &elsewhere))
        .await
        .unwrap();
    env.dav.clear_log();
    let restored = env
        .handle
        .restore_calendar_events(
            vec![copy],
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(restored[0].outcome, EventRestoreOutcome::CalendarGone),
        "{restored:?}"
    );
    assert!(writes(&env).is_empty());
    assert!(on_server(&env, &c.team_path, "standup.ics").is_none());
}

#[tokio::test]
async fn a_save_that_changes_nothing_writes_nothing() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("standup.ics", SERIES)]).await;
    let (series, _) = find(&env, "Standup").await[0];
    let (base, revision) = open(&env, series, None).await;
    env.dav.clear_log();
    let answer = env
        .handle
        .update_calendar_event(
            series,
            None,
            revision,
            base.clone(),
            base,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            EventWrite::Saved {
                changed: false,
                kept: true,
                scope: EditScope::Series,
                ..
            }
        ),
        "{answer:?}"
    );
    assert!(writes(&env).is_empty());
}
#[tokio::test]
async fn settings_are_kept_per_person_and_checked() {
    let env = env(DavState::default()).await;
    assert_eq!(
        env.handle.calendar_settings().await.unwrap(),
        CalendarSettings::default()
    );
    let mut s = CalendarSettings::default();
    s.work_start = "09:00".into();
    s.time_zone = Some("America/New_York".into());
    assert_eq!(
        env.handle.set_calendar_settings(s.clone()).await.unwrap(),
        Ok(s.clone())
    );
    assert_eq!(env.handle.calendar_settings().await.unwrap(), s);
    let mut bad = s.clone();
    bad.work_end = "08:00".into();
    bad.time_zone = Some("Mars/Base".into());
    let problems = env
        .handle
        .set_calendar_settings(bad)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert_eq!(env.handle.calendar_settings().await.unwrap(), s);
    // A signed number is not a time.
    let mut signed = s.clone();
    signed.work_start = "+8:30".into();
    assert!(env
        .handle
        .set_calendar_settings(signed)
        .await
        .unwrap()
        .is_err());
}

#[tokio::test]
async fn all_day_and_repeating_new_events() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let all_day = EventFields {
        summary: "Trip".into(),
        all_day: true,
        start_date: "2026-11-27".into(),
        end_date: "2026-11-29".into(),
        repeat: Repeat::None,
        ..EventFields::default()
    };
    let editor = saved(
        env.handle
            .create_calendar_event(
                c.work,
                all_day.clone(),
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(editor.fields.unwrap(), all_day);
    let range = env
        .handle
        .calendar_events(EventQuery {
            from: NOV.0,
            to: NOV.1,
            time_zone: "America/New_York".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    let trip = range
        .occurrences
        .iter()
        .find(|o| o.summary == "Trip")
        .unwrap();
    assert!(trip.all_day);
    assert_eq!(trip.start_date.as_deref(), Some("2026-11-27"));
    // The day after the last.
    assert_eq!(trip.end_date.as_deref(), Some("2026-11-30"));
}

#[path = "meeting_tests.rs"]
mod meeting_tests;

#[path = "calendar_transfer_tests.rs"]
mod transfer_tests;

#[path = "calendar_subscribe_tests.rs"]
mod subscribe_tests;

#[path = "calendar_split_tests.rs"]
mod split_tests;
