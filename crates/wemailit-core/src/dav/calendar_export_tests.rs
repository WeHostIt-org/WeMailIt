//! Exporting a calendar as a file (calendar-export-save-all.html, D2 to
//! D6) against the DAV fake: made from the stored copy, one `VCALENDAR`,
//! WeMailIt's own lines left out, a repeating event whole when any of its
//! days is between the dates, read-only shared calendars too, Recently
//! Deleted never, nothing asked of the mail server.

#![allow(clippy::needless_pass_by_value)] // tests: plain fixtures

use super::*;
use crate::calendar::export::ExportDates;
use crate::calendar::EventQuery;

fn ics(body: &str) -> Vec<u8> {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Inverse inc.//SOGo 5.0//EN\r\n{body}END:VCALENDAR\r\n")
        .into_bytes()
}

/// A weekly series on Mondays from 5 January 2026 to 23 February 2026, in
/// Berlin time.
const WEEKLY: &str = "BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20260101T000000Z\r\n\
SUMMARY:Standup\r\nDTSTART;TZID=Europe/Berlin:20260105T090000\r\n\
DTEND;TZID=Europe/Berlin:20260105T091500\r\nRRULE:FREQ=WEEKLY;UNTIL=20260223T080000Z\r\n\
END:VEVENT\r\n";

fn single(uid: &str, start: &str, extra: &str) -> Vec<u8> {
    ics(&format!(
        "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:{uid}\r\n\
         DTSTART:{start}\r\nDURATION:PT1H\r\n{extra}END:VEVENT\r\n"
    ))
}

#[allow(clippy::unnecessary_wraps)] // as `export_calendar` takes them
fn dates(from: &str, to: &str) -> Option<ExportDates> {
    Some(ExportDates {
        from: from.into(),
        to: to.into(),
        time_zone: "Europe/Berlin".into(),
    })
}

/// Work (writable) and Team (read-only, shown) after a sync.
async fn calendars(env: &Env) -> (DavCollectionId, DavCollectionId, String) {
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    let team = env
        .dav
        .add_collection(DavKind::Calendar, "team", "Team Holidays");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == team)
            .unwrap()
            .read_only = true;
    });
    env.dav.put_item(&work, "standup.ics", &ics(WEEKLY));
    env.dav.put_item(
        &work,
        "dentist.ics",
        &single(
            "dentist",
            "20260310T080000Z",
            "X-WEMAILIT-ADDED-FROM:message-7\r\n",
        ),
    );
    env.dav.put_item(
        &work,
        "offsite.ics",
        &ics(
            "BEGIN:VEVENT\r\nUID:offsite\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:offsite\r\n\
              DTSTART;VALUE=DATE:20261201\r\nDTEND;VALUE=DATE:20261203\r\n\
              ATTENDEE:mailto:sam@example.org\r\nEND:VEVENT\r\n",
        ),
    );
    env.dav.put_item(
        &team,
        "closed.ics",
        &single("closed", "20261224T080000Z", ""),
    );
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
    let team_id = id("Team Holidays");
    env.handle.set_calendar_shown(team_id, true).await.unwrap();
    sync_calendars_now(env).await;
    (id("Work"), team_id, work)
}

#[tokio::test]
async fn a_calendar_is_exported_whole_from_the_stored_copy() {
    let env = env(DavState::default()).await;
    let (work, _, _) = calendars(&env).await;
    env.dav.clear_log();
    let file = env.handle.export_calendar(work, None).await.unwrap();
    assert!(env.dav.log().is_empty(), "nothing asked of the mail server");
    assert_eq!(file.file_name, "Work.ics");
    assert_eq!((file.count, file.skipped), (3, 0));
    assert!(file.ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
    assert!(file.ics.contains("X-WR-CALNAME:Work\r\n"));
    assert!(file.ics.ends_with("END:VCALENDAR\r\n"));
    assert_eq!(file.ics.matches("BEGIN:VCALENDAR").count(), 1);
    assert_eq!(file.ics.matches("BEGIN:VEVENT").count(), 3);
    // Each event as stored, WeMailIt's own line left out, the people kept.
    assert!(file.ics.contains(WEEKLY));
    assert!(!file.ics.contains("X-WEMAILIT-"));
    assert!(file.ics.contains("ATTENDEE:mailto:sam@example.org\r\n"));
    assert!(
        !file.ics.contains("SOGo"),
        "the server's own lines are not the file's"
    );
    // WeMailIt's own Import reads it back.
    let read = crate::calendar::file::split(file.ics.as_bytes()).unwrap();
    assert_eq!(read.items.len(), 3);
}

#[tokio::test]
async fn only_the_events_with_a_day_between_the_dates_and_a_series_whole() {
    let env = env(DavState::default()).await;
    let (work, _, _) = calendars(&env).await;
    // A Monday of the series is in the range: the series comes whole.
    let file = env
        .handle
        .export_calendar(work, dates("2026-02-01", "2026-02-10"))
        .await
        .unwrap();
    assert_eq!(file.file_name, "Work 2026-02-01 to 2026-02-10.ics");
    assert_eq!(file.count, 1);
    assert!(file.ics.contains(WEEKLY));
    // Inside the series' span, but no Monday: nothing (no file).
    let file = env
        .handle
        .export_calendar(work, dates("2026-02-03", "2026-02-07"))
        .await
        .unwrap();
    assert_eq!((file.count, file.ics.as_str()), (0, ""));
    // After the series ended: the dentist only.
    let file = env
        .handle
        .export_calendar(work, dates("2026-03-01", "2026-03-31"))
        .await
        .unwrap();
    assert_eq!(file.count, 1);
    assert!(file.ics.contains("UID:dentist"));
    // An all-day event counts by its days in the zone, not by the index's
    // wider span: the day before it is not one of its days.
    let file = env
        .handle
        .export_calendar(work, dates("2026-11-30", "2026-11-30"))
        .await
        .unwrap();
    assert_eq!(file.count, 0);
    let file = env
        .handle
        .export_calendar(work, dates("2026-12-02", "2026-12-02"))
        .await
        .unwrap();
    assert_eq!(file.count, 1);
    assert!(file.ics.contains("UID:offsite"));
    // The whole year: everything.
    let file = env
        .handle
        .export_calendar(work, dates("2026-01-01", "2026-12-31"))
        .await
        .unwrap();
    assert_eq!(file.count, 3);
}

#[tokio::test]
async fn dates_that_are_not_days_or_too_far_apart_are_refused() {
    let env = env(DavState::default()).await;
    let (work, _, _) = calendars(&env).await;
    for (d, field) in [
        (dates("2026-12-31", "2026-01-01"), "to"),
        (dates("2026-01-01", "2036-06-01"), "to"),
        (dates("yesterday", "2026-01-01"), "from"),
        (
            Some(ExportDates {
                from: "2026-01-01".into(),
                to: "2026-01-02".into(),
                time_zone: "Mars/Olympus".into(),
            }),
            "timeZone",
        ),
    ] {
        let e = env.handle.export_calendar(work, d).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidInput, "{field}");
        assert_eq!(e.field, Some(field));
    }
}

#[tokio::test]
async fn a_read_only_shared_calendar_is_exported_as_the_server_gave_it() {
    let env = env(DavState::default()).await;
    let (_, team, _) = calendars(&env).await;
    let file = env.handle.export_calendar(team, None).await.unwrap();
    assert_eq!(file.file_name, "Team Holidays.ics");
    assert_eq!(file.count, 1);
    assert!(file.ics.contains("UID:closed"));
}

#[tokio::test]
async fn an_empty_calendar_makes_no_file_and_another_persons_is_not_found() {
    let env = env(DavState::default()).await;
    let empty = env.dav.add_collection(DavKind::Calendar, "empty", "Empty");
    let _ = empty;
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let id = list.accounts[0].calendars[0].id;
    let file = env.handle.export_calendar(id, None).await.unwrap();
    assert_eq!((file.count, file.skipped, file.ics.as_str()), (0, 0, ""));
    assert_eq!(file.file_name, "Empty.ics");
    let nobody = env
        .handle
        .export_calendar(DavCollectionId(999_999), None)
        .await;
    assert_eq!(nobody.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_deleted_event_is_not_exported_while_it_waits_under_recently_deleted() {
    let env = env(DavState::default()).await;
    let (work, _, _) = calendars(&env).await;
    let range = env
        .handle
        .calendar_events(EventQuery {
            from: 1_772_323_200, // 1 March 2026
            to: 1_775_001_600,   // 1 April 2026
            time_zone: "Europe/Berlin".into(),
            show_declined: false,
        })
        .await
        .unwrap();
    let dentist = range
        .occurrences
        .iter()
        .find(|o| o.summary == "dentist")
        .unwrap()
        .event;
    let editor = env
        .handle
        .calendar_event_editor(dentist, None)
        .await
        .unwrap();
    env.handle
        .delete_calendar_event(
            dentist,
            None,
            true,
            editor.revision.unwrap(),
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
    let file = env.handle.export_calendar(work, None).await.unwrap();
    assert_eq!(file.count, 2);
    assert!(!file.ics.contains("UID:dentist"));
}

#[tokio::test]
async fn a_calendar_of_many_pages_is_exported_whole_and_by_dates() {
    use crate::calendar::export::{EXPORT_PAGE_ITEMS, EXPORT_PAGE_ROWS};
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    // More items than a page of items and more index rows than a page of
    // rows: every page is read, each in turn.
    let n = EXPORT_PAGE_ROWS + 2 * EXPORT_PAGE_ITEMS + 3;
    for i in 0..n {
        env.dav.put_item(
            &work,
            &format!("e{i}.ics"),
            &single(&format!("e{i}"), "20260310T080000Z", ""),
        );
    }
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let id = list.accounts[0].calendars[0].id;
    let file = env.handle.export_calendar(id, None).await.unwrap();
    assert_eq!(file.count as usize, n);
    let file = env
        .handle
        .export_calendar(id, dates("2026-03-10", "2026-03-10"))
        .await
        .unwrap();
    assert_eq!(file.count as usize, n);
    for i in 0..n {
        assert!(file.ics.contains(&format!("UID:e{i}\r\n")));
    }
}

#[tokio::test]
async fn only_these_dates_keeps_events_the_index_could_not_read() {
    let env = env(DavState::default()).await;
    let work = env.dav.add_collection(DavKind::Calendar, "work", "Work");
    env.dav
        .put_item(&work, "dated.ics", &single("dated", "20260310T080000Z", ""));
    // No start: the index has no row for it, yet All Events holds it, so
    // Only These Dates does too (one event too many beats one silently
    // missing).
    env.dav.put_item(
        &work,
        "nostart.ics",
        &ics("BEGIN:VEVENT\r\nUID:nostart\r\nDTSTAMP:20260101T000000Z\r\nSUMMARY:x\r\nEND:VEVENT\r\n"),
    );
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let id = list.accounts[0].calendars[0].id;
    let all = env.handle.export_calendar(id, None).await.unwrap();
    assert_eq!(all.count, 2);
    let file = env
        .handle
        .export_calendar(id, dates("2026-07-01", "2026-07-31"))
        .await
        .unwrap();
    assert_eq!(file.count, 1, "{}", file.ics);
    assert!(file.ics.contains("UID:nostart"));
    assert!(!file.ics.contains("UID:dated"));
}

#[tokio::test]
async fn exports_never_take_every_reader_and_wait_briefly_then_are_busy() {
    let env = env(DavState::default()).await;
    let (work, _, _) = calendars(&env).await;
    let held = env.scope.hold_export_turns();
    let started = std::time::Instant::now();
    let err = env.handle.export_calendar(work, None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    assert!(started.elapsed() >= crate::calendar::export::EXPORT_WAIT);
    // Other reads go on meanwhile.
    env.handle.calendars().await.unwrap();
    drop(held);
    assert_eq!(
        env.handle.export_calendar(work, None).await.unwrap().count,
        3
    );
}
