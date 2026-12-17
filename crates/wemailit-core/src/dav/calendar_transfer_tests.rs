//! Moving and copying events between calendars (calendar-next decisions 5
//! to 7) against the DAV fake: the server's `MOVE` with a copy under
//! Recently Deleted first, copy-check-remove when the server does not move,
//! meetings, read-only calendars, a stop half way, and Copy To My Calendar.

use super::*;
use crate::calendar::transfer::{
    EventTransfer, HalfDone, MoveWay, Place, TransferChoice, TransferMode, TransferResolved,
};
use crate::dav::fake::Canned;

/// A meeting the account organizes, with two people.
const MINE: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:review-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SEQUENCE:3\r\n\
SUMMARY:Design Review\r\n\
DESCRIPTION:Bring the drafts\r\n\
DTSTART:20261124T090000Z\r\n\
DTEND:20261124T100000Z\r\n\
ORGANIZER:mailto:ada@example.org\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:ben@example.org\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:lee@example.org\r\n\
BEGIN:VALARM\r\n\
ACTION:EMAIL\r\n\
SUMMARY:x\r\n\
DESCRIPTION:x\r\n\
ATTENDEE:mailto:ben@example.org\r\n\
TRIGGER:-PT15M\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

/// Work, Team (read-only) and Home, with `items` in Work, after a sync.
async fn three(env: &Env, items: &[(&str, &[u8])]) -> (Cals, String, DavCollectionId) {
    let home_path = env.dav.add_collection(DavKind::Calendar, "home", "Home");
    let c = cals(env, items).await;
    let list = env.handle.calendars().await.unwrap();
    let home = list.accounts[0]
        .calendars
        .iter()
        .find(|x| x.name == "Home")
        .unwrap()
        .id;
    (c, home_path, home)
}

fn requests(env: &Env, method: &str) -> Vec<crate::dav::fake::Logged> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| l.method == method)
        .collect()
}

fn names(env: &Env, path: &str) -> Vec<String> {
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|c| c.path == path)
            .unwrap()
            .items
            .keys()
            .cloned()
            .collect()
    })
}

/// The event titled `summary` in calendar `cal` (Team holds a "Dentist" too).
async fn pick(env: &Env, summary: &str, cal: DavCollectionId) -> CalendarEventId {
    for (id, _) in find(env, summary).await {
        let editor = env.handle.calendar_event_editor(id, None).await.unwrap();
        if editor.calendar == cal {
            return id;
        }
    }
    panic!("no {summary} in {cal:?}");
}

async fn revision(env: &Env, id: CalendarEventId) -> String {
    env.handle
        .calendar_event_editor(id, None)
        .await
        .unwrap()
        .revision
        .unwrap()
}

#[tokio::test]
async fn calendar_move_asks_the_server_to_move_and_keeps_a_copy_first() {
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.clear_log();
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev.clone()))
        .await
        .unwrap();
    let EventTransfer::Moved {
        event: Some(moved),
        way: MoveWay::ServerMove,
    } = answer
    else {
        panic!("{answer:?}");
    };
    let sent = requests(&env, "MOVE");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].if_match.as_deref(), Some(rev.as_str()));
    assert_eq!(sent[0].overwrite.as_deref(), Some("F"));
    assert!(sent[0]
        .destination
        .as_deref()
        .unwrap()
        .ends_with(&format!("{home_path}dentist.ics")));
    // Nothing was PUT or DELETEd: the server moved it as it was.
    assert!(writes(&env).is_empty());
    assert!(names(&env, &c.work_path).is_empty());
    assert_eq!(
        on_server(&env, &home_path, "dentist.ics")
            .unwrap()
            .as_bytes(),
        REMINDED
    );
    // Stored in its new calendar here, gone from the old one.
    assert_eq!(pick(&env, "Dentist", home).await, moved);
    assert_eq!(find(&env, "Dentist").await.len(), 2);
    let editor = env.handle.calendar_event_editor(moved, None).await.unwrap();
    assert_eq!(editor.calendar, home);
    // The copy kept first was dropped once the move was confirmed (review
    // H1): nothing under Recently Deleted, nothing open.
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    assert!(env
        .handle
        .open_calendar_transfers()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_falls_back_to_copy_check_remove_when_the_server_does_not_move() {
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("standup.ics", SERIES)]).await;
    let (id, _) = find(&env, "Standup").await[0];
    let rev = revision(&env, id).await;
    env.dav.clear_log();
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev.clone()))
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            EventTransfer::Moved {
                event: Some(_),
                way: MoveWay::CopyThenRemove,
            }
        ),
        "{answer:?}"
    );
    // MOVE first, then the copy (only where nothing is), then the delete of
    // the original against the version read.
    let log: Vec<String> = env
        .dav
        .log()
        .into_iter()
        .filter(|l| matches!(l.method.as_str(), "MOVE" | "PUT" | "DELETE"))
        .map(|l| l.method)
        .collect();
    assert_eq!(log, ["MOVE", "PUT", "DELETE"]);
    let put = &requests(&env, "PUT")[0];
    assert_eq!(put.if_none_match.as_deref(), Some("*"));
    assert_eq!(put.path, format!("{home_path}standup.ics"));
    let delete = &requests(&env, "DELETE")[0];
    assert_eq!(delete.if_match.as_deref(), Some(rev.as_str()));
    // The whole series with its changed day, unchanged, in Home.
    assert_eq!(
        on_server(&env, &home_path, "standup.ics")
            .unwrap()
            .as_bytes(),
        SERIES
    );
    assert!(names(&env, &c.work_path).is_empty());
    // No Recently Deleted copy: the refused MOVE's was dropped again, and
    // the delete's once the move was done (review H1).
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    assert!(!find(&env, "Standup").await.is_empty());
    assert!(!find(&env, "Standup (late)").await.is_empty());
}

#[tokio::test]
async fn calendar_move_stopped_half_way_says_both_copies_exist() {
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(501));
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.canned(
        "DELETE",
        &format!("{}dentist.ics", c.work_path),
        Canned::status(500),
    );
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev.clone()))
        .await
        .unwrap();
    let EventTransfer::Half(half) = answer else {
        panic!("{answer:?}");
    };
    // Read again: the original is still there, so it says so (review M5).
    assert_eq!(half.why, HalfDone::RemovalUnanswered);
    assert_eq!(half.place, Place::Both);
    assert_eq!(half.original, Some(id));
    assert!(half.event.is_some());
    assert!(half.can_remove);
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
    // The original is there: no copy under Recently Deleted.
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    // Recorded, and shown again with its choices.
    let open = env.handle.open_calendar_transfers().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, half.id);
    assert_eq!(open[0].place, Place::Both);
    assert!(open[0].can_remove);
    // Removing the original: only the version that was copied.
    env.dav.with(|s| s.canned.clear());
    env.dav.clear_log();
    let done = env
        .handle
        .resolve_calendar_transfer(half.id, TransferChoice::RemoveOriginal)
        .await
        .unwrap();
    assert!(matches!(done, TransferResolved::Moved { .. }), "{done:?}");
    assert_eq!(
        requests(&env, "DELETE")[0].if_match.as_deref(),
        Some(rev.as_str())
    );
    assert!(names(&env, &c.work_path).is_empty());
    assert!(env
        .handle
        .open_calendar_transfers()
        .await
        .unwrap()
        .is_empty());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_never_goes_over_a_newer_version_or_an_item_there() {
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    // An old revision: changed elsewhere, nothing asked of the server.
    env.dav.clear_log();
    let stale = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some("\"old\"".into()))
        .await
        .unwrap();
    assert!(
        matches!(stale, EventTransfer::Changed(Some(_))),
        "{stale:?}"
    );
    assert!(requests(&env, "MOVE").is_empty());
    // Changed on the server since it was read: the MOVE's If-Match fails.
    let theirs = String::from_utf8(REMINDED.to_vec())
        .unwrap()
        .replace("SUMMARY:Dentist", "SUMMARY:Dentist (moved)");
    env.dav
        .put_item(&c.work_path, "dentist.ics", theirs.as_bytes());
    let changed = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    assert!(
        matches!(changed, EventTransfer::Changed(Some(_))),
        "{changed:?}"
    );
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(names(&env, &home_path).is_empty());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    // Something already at its name in Home: never written over.
    let rev = revision(&env, id).await;
    env.dav.put_item(&home_path, "dentist.ics", REMINDED);
    let taken = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .map_err(|e| e.code);
    assert_eq!(taken.map(drop), Err(ErrorCode::Refused));
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_refuses_read_only_calendars_and_the_same_calendar() {
    let env = env(DavState::default()).await;
    let (c, _, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.clear_log();
    // Into a read-only calendar: refused, for a copy too.
    for mode in [TransferMode::Move, TransferMode::Copy] {
        let into_team = env
            .handle
            .transfer_calendar_event(id, c.team, mode, Some(rev.clone()))
            .await
            .map_err(|e| e.code);
        assert_eq!(into_team.map(drop), Err(ErrorCode::Refused));
    }
    // The calendar it is in already.
    let same = env
        .handle
        .transfer_calendar_event(id, c.work, TransferMode::Move, Some(rev.clone()))
        .await
        .map_err(|e| e.code);
    assert_eq!(same.map(drop), Err(ErrorCode::InvalidInput));
    // A move without the version read.
    let blind = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, None)
        .await
        .map_err(|e| e.code);
    assert_eq!(blind.map(drop), Err(ErrorCode::InvalidInput));
    // Out of a read-only calendar: not moved (it can be copied).
    let holiday = pick(&env, "Dentist", c.team).await;
    let rev = revision(&env, holiday).await;
    let out_of_team = env
        .handle
        .transfer_calendar_event(holiday, home, TransferMode::Move, Some(rev))
        .await
        .map_err(|e| e.code);
    assert_eq!(out_of_team.map(drop), Err(ErrorCode::Refused));
    assert!(env
        .dav
        .log()
        .iter()
        .all(|l| !matches!(l.method.as_str(), "MOVE" | "PUT" | "DELETE")));
}

#[tokio::test]
async fn calendar_meeting_moves_only_by_the_server_and_is_never_copied_and_removed() {
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("review.ics", MINE)]).await;
    let (id, _) = find(&env, "Design Review").await[0];
    let rev = revision(&env, id).await;
    // The server does not move: nothing changes (copying and removing a
    // meeting would make the server send invitations and cancellations).
    env.dav.with(|s| s.refuse_move = Some(405));
    env.dav.clear_log();
    let refused = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev.clone()))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Refused);
    assert!(refused.message.contains("did not move this meeting"));
    assert!(writes(&env).is_empty());
    assert!(on_server(&env, &c.work_path, "review.ics").is_some());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    // It does: the meeting moves as it is, people and answers kept.
    env.dav.with(|s| s.refuse_move = None);
    let moved = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    assert!(
        matches!(
            moved,
            EventTransfer::Moved {
                way: MoveWay::ServerMove,
                ..
            }
        ),
        "{moved:?}"
    );
    assert_eq!(
        on_server(&env, &home_path, "review.ics")
            .unwrap()
            .as_bytes(),
        MINE
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn calendar_copy_is_a_new_event_without_people_noting_where_it_came_from() {
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("review.ics", MINE)]).await;
    let (id, _) = find(&env, "Design Review").await[0];
    env.dav.clear_log();
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Copy, None)
        .await
        .unwrap();
    let EventTransfer::Copied {
        event: Some(copy),
        without_people: true,
    } = answer
    else {
        panic!("{answer:?}");
    };
    assert_ne!(copy, id);
    let puts = writes(&env);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].if_none_match.as_deref(), Some("*"));
    let name = puts[0].path.strip_prefix(&home_path).unwrap().to_owned();
    let body = on_server(&env, &home_path, &name).unwrap();
    assert!(!body.contains("UID:review-1\r\n"), "{body}");
    assert!(!body.contains("ORGANIZER"), "{body}");
    assert!(!body.contains("ATTENDEE"), "{body}");
    assert!(!body.contains("ACTION:EMAIL"), "{body}");
    assert!(body.contains("SEQUENCE:0\r\n"), "{body}");
    assert!(body.contains("DTSTART:20261124T090000Z\r\n"), "{body}");
    assert!(
        body.contains("Bring the drafts\\n\\nCopied by WeMailIt from"),
        "{body}"
    );
    // The original stays as it was.
    assert_eq!(
        on_server(&env, &c.work_path, "review.ics")
            .unwrap()
            .as_bytes(),
        MINE
    );
    assert_eq!(find(&env, "Design Review").await.len(), 2);
    // The copy is the account's own event: it can be changed.
    let editor = env.handle.calendar_event_editor(copy, None).await.unwrap();
    assert_eq!(editor.not_editable, None);
    assert!(editor.fields.unwrap().attendees.is_empty());
}

#[tokio::test]
async fn calendar_copy_to_my_calendar_from_a_read_only_one() {
    let env = env(DavState::default()).await;
    let (c, _, _) = three(&env, &[]).await;
    let holiday = pick(&env, "Dentist", c.team).await;
    let answer = env
        .handle
        .transfer_calendar_event(holiday, c.work, TransferMode::Copy, None)
        .await
        .unwrap();
    let EventTransfer::Copied {
        event: Some(copy),
        without_people: false,
    } = answer
    else {
        panic!("{answer:?}");
    };
    let names = names(&env, &c.work_path);
    assert_eq!(names.len(), 1);
    let body = on_server(&env, &c.work_path, &names[0]).unwrap();
    assert!(!body.contains("UID:dentist-1\r\n"), "{body}");
    assert!(
        body.contains("DESCRIPTION:Copied by WeMailIt from the calendar \"Team\""),
        "{body}"
    );
    // Its reminder (a display one) is kept.
    assert!(body.contains("TRIGGER:-PT15M\r\n"), "{body}");
    assert!(on_server(&env, &c.team_path, "holiday.ics").is_some());
    let editor = env.handle.calendar_event_editor(copy, None).await.unwrap();
    assert_eq!(editor.calendar, c.work);
}

/// A series of the account's own whose second day was changed to invite
/// someone (review M4: the series' own event has no people).
const DAY_WITH_PEOPLE: &[u8] = b"BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:test\r\n\
BEGIN:VEVENT\r\n\
UID:sync-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
SUMMARY:Sync\r\n\
DTSTART:20261123T090000Z\r\n\
DTEND:20261123T093000Z\r\n\
RRULE:FREQ=DAILY;COUNT=5\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
UID:sync-1\r\n\
DTSTAMP:20260101T000000Z\r\n\
RECURRENCE-ID:20261124T090000Z\r\n\
SUMMARY:Sync\r\n\
DTSTART:20261124T100000Z\r\n\
DTEND:20261124T103000Z\r\n\
ORGANIZER:mailto:ada@example.org\r\n\
ATTENDEE:mailto:ben@example.org\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

#[tokio::test]
async fn calendar_move_of_a_series_with_people_on_one_day_is_a_meeting() {
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("sync.ics", DAY_WITH_PEOPLE)]).await;
    let (id, _) = find(&env, "Sync").await[0];
    let rev = revision(&env, id).await;
    env.dav.clear_log();
    let refused = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap_err();
    assert!(refused.message.contains("did not move this meeting"));
    // Never copied and removed: nothing written, nothing told.
    assert!(writes(&env).is_empty());
    assert!(names(&env, &home_path).is_empty());
    assert!(on_server(&env, &c.work_path, "sync.ics").is_some());
}

#[tokio::test]
async fn calendar_move_answer_without_meaning_reads_both_calendars_first() {
    // A 5xx after the server moved it: read again, it is done.
    let env = super::env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.canned(
        "MOVE",
        &format!("{}dentist.ics", c.work_path),
        Canned::status(504),
    );
    env.dav.delete_item(&c.work_path, "dentist.ics");
    env.dav.put_item(&home_path, "dentist.ics", REMINDED);
    env.dav.clear_log();
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            EventTransfer::Moved {
                way: MoveWay::ServerMove,
                ..
            }
        ),
        "{answer:?}"
    );
    // No fallback copy, nothing under Recently Deleted.
    assert!(writes(&env).is_empty());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());

    // A 500 where nothing moved: read again, still in Work and not in
    // Home, so the fallback copy starts.
    let env = super::env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.with(|s| s.refuse_move = Some(500));
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            EventTransfer::Moved {
                way: MoveWay::CopyThenRemove,
                ..
            }
        ),
        "{answer:?}"
    );
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
    assert!(names(&env, &c.work_path).is_empty());

    // A 404 about the place it goes: the original is there, so it is
    // not "gone"; the fallback copy moves it.
    let env = super::env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.with(|s| s.refuse_move = Some(404));
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    assert!(matches!(answer, EventTransfer::Moved { .. }), "{answer:?}");
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
}

#[tokio::test]
async fn calendar_move_refusals_say_what_they_are() {
    for (status, code, text) in [
        (403, ErrorCode::Refused, "may not move"),
        (401, ErrorCode::AuthenticationFailed, ""),
    ] {
        let env = env(DavState::default()).await;
        let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
        let id = pick(&env, "Dentist", c.work).await;
        let rev = revision(&env, id).await;
        env.dav.with(|s| s.refuse_move = Some(status));
        env.dav.clear_log();
        let err = env
            .handle
            .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
            .await
            .unwrap_err();
        assert_eq!(err.code, code, "{status}: {err:?}");
        assert!(err.message.contains(text), "{status}: {}", err.message);
        // Nothing copied, nothing kept, nothing open.
        assert!(writes(&env).is_empty());
        assert!(names(&env, &home_path).is_empty());
        assert!(env
            .handle
            .deleted_calendar_events()
            .await
            .unwrap()
            .is_empty());
        assert!(env
            .handle
            .open_calendar_transfers()
            .await
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn calendar_move_copy_not_the_same_keeps_the_original() {
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    // The server keeps the copy without its reminder.
    let without = String::from_utf8(REMINDED.to_vec())
        .unwrap()
        .replace("TRIGGER:-PT15M", "TRIGGER:-PT5M");
    env.dav.with(|s| s.after_put = Some(without.into_bytes()));
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    let EventTransfer::Half(half) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(half.why, HalfDone::CopyDiffers);
    assert_eq!(half.place, Place::Both);
    assert!(!half.can_remove);
    assert!(requests(&env, "DELETE").is_empty());
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
    // Removing the original is not done for a copy that is not the same.
    let still = env
        .handle
        .resolve_calendar_transfer(half.id, TransferChoice::RemoveOriginal)
        .await
        .unwrap();
    assert!(matches!(still, TransferResolved::Open(_)), "{still:?}");
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    // Keep Both forgets the move.
    let kept = env
        .handle
        .resolve_calendar_transfer(half.id, TransferChoice::KeepBoth)
        .await
        .unwrap();
    assert_eq!(kept, TransferResolved::Closed);
    assert!(env
        .handle
        .open_calendar_transfers()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_copy_without_an_answer_reads_the_new_calendar() {
    // The copy arrived though its answer did not: half done, both known.
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    let put_path = format!("{home_path}dentist.ics");
    env.dav.canned("PUT", &put_path, Canned::status(500));
    env.dav.put_item(&home_path, "dentist.ics", REMINDED);
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev.clone()))
        .await
        .unwrap();
    let EventTransfer::Half(half) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(half.why, HalfDone::CopyUnanswered);
    assert_eq!(half.place, Place::Both);
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());

    // It did not arrive: an error, and nothing open.
    let env = super::env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    env.dav.canned(
        "PUT",
        &format!("{home_path}dentist.ics"),
        Canned::status(500),
    );
    assert!(env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .is_err());
    assert!(names(&env, &home_path).is_empty());
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(env
        .handle
        .open_calendar_transfers()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_removal_that_happened_is_done() {
    // The delete got no answer but happened: read again, it is moved.
    let env = env(DavState::default()).await;
    env.dav.with(|s| s.refuse_move = Some(405));
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    let rev = revision(&env, id).await;
    let path = format!("{}dentist.ics", c.work_path);
    env.dav.canned("DELETE", &path, Canned::status(503));
    // The fake answers the canned status without deleting: the item goes
    // as the server would have removed it.
    let work = c.work_path.clone();
    let answer = {
        let fut = env
            .handle
            .transfer_calendar_event(id, home, TransferMode::Move, Some(rev));
        // Remove it once the copy is in Home (before the DELETE is read).
        tokio::pin!(fut);
        loop {
            tokio::select! {
                out = &mut fut => break out,
                () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {
                    if on_server(&env, &home_path, "dentist.ics").is_some() {
                        env.dav.delete_item(&work, "dentist.ics");
                    }
                }
            }
        }
    }
    .unwrap();
    assert!(matches!(answer, EventTransfer::Moved { .. }), "{answer:?}");
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_move_stopped_between_its_steps_is_found_at_the_next_start() {
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("dentist.ics", REMINDED)]).await;
    let id = pick(&env, "Dentist", c.work).await;
    // An earlier run wrote the copy, then stopped.
    env.dav.put_item(&home_path, "dentist.ics", REMINDED);
    let t = env
        .scope
        .record_interrupted_move_for_tests(id, home)
        .await
        .unwrap();
    let open = env.handle.open_calendar_transfers().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, t);
    assert_eq!(open[0].why, HalfDone::Interrupted);
    assert_eq!(open[0].place, Place::Both);
    assert!(open[0].can_remove);
    let done = env
        .handle
        .resolve_calendar_transfer(t, TransferChoice::RemoveOriginal)
        .await
        .unwrap();
    assert!(matches!(done, TransferResolved::Moved { .. }), "{done:?}");
    assert!(names(&env, &c.work_path).is_empty());
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn calendar_put_back_of_a_moved_copy_never_makes_the_event_twice() {
    // The move's answer does not say and neither calendar can be read:
    // the copy stays under Recently Deleted (the only sure copy).
    let env = env(DavState::default()).await;
    let (c, home_path, home) = three(&env, &[("review.ics", MINE)]).await;
    let (id, _) = find(&env, "Design Review").await[0];
    let rev = revision(&env, id).await;
    env.dav.canned(
        "MOVE",
        &format!("{}review.ics", c.work_path),
        Canned::status(504),
    );
    for path in [&c.work_path, &home_path] {
        env.dav.canned("REPORT", path, Canned::status(503));
    }
    // It did move.
    env.dav.delete_item(&c.work_path, "review.ics");
    env.dav.put_item(&home_path, "review.ics", MINE);
    let answer = env
        .handle
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    let EventTransfer::Half(half) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(half.why, HalfDone::MoveUnanswered);
    assert_eq!(half.place, Place::Unknown);
    assert!(half.copy.is_some());
    let deleted = env.handle.deleted_calendar_events().await.unwrap();
    assert_eq!(deleted.len(), 1);
    // Put Back looks in Home first: it is there, so nothing is written
    // (no second event with the same UID, nobody invited again).
    env.dav.with(|s| s.canned.clear());
    env.dav.clear_log();
    let out = env
        .handle
        .restore_calendar_events(
            vec![deleted[0].id],
            // A meeting with people: Put Back And Invite Again was
            // chosen (Meetings D6), yet nothing is sent, as it is there.
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(
        out[0].outcome,
        crate::calendar::write::EventRestoreOutcome::Exists
    );
    assert!(writes(&env).is_empty());
    assert!(names(&env, &c.work_path).is_empty());
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
}

#[test]
fn calendar_move_answers_are_read_by_their_meaning() {
    use crate::dav::client::{move_outcome, MoveOutcome as O, MoveRefusal as R};
    assert_eq!(move_outcome(201, b""), O::Moved);
    assert_eq!(move_outcome(204, b""), O::Moved);
    assert_eq!(move_outcome(200, b""), O::Unknown(200));
    assert_eq!(move_outcome(412, b""), O::Precondition);
    assert_eq!(move_outcome(404, b""), O::NotFound);
    assert_eq!(move_outcome(401, b""), O::Refused(R::SignIn));
    assert_eq!(move_outcome(403, b""), O::Refused(R::Forbidden));
    assert_eq!(move_outcome(302, b""), O::Refused(R::Redirect));
    assert_eq!(move_outcome(405, b""), O::Refused(R::NotSupported(405)));
    assert_eq!(move_outcome(502, b""), O::Refused(R::NotSupported(502)));
    assert_eq!(move_outcome(500, b""), O::Unknown(500));
    assert_eq!(move_outcome(503, b""), O::Unknown(503));
    let inner = |status: &str| {
        format!(
            "<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\"><d:response>\
             <d:href>/cal/a.ics</d:href><d:status>HTTP/1.1 {status}</d:status>\
             </d:response></d:multistatus>"
        )
    };
    assert_eq!(move_outcome(207, inner("201 Created").as_bytes()), O::Moved);
    assert_eq!(
        move_outcome(207, inner("423 Locked").as_bytes()),
        O::Refused(R::NotSupported(423))
    );
    assert_eq!(
        move_outcome(207, inner("500 Oops").as_bytes()),
        O::Unknown(500)
    );
    assert_eq!(move_outcome(207, b"not xml"), O::Unknown(207));
}

#[test]
fn calendar_meeting_is_any_attendee_or_someone_elses_organizer_in_any_event() {
    use crate::calendar::transfer::{is_meeting, names_people, without_organizer};
    let own = "ada@example.org";
    assert!(is_meeting(DAY_WITH_PEOPLE, own));
    assert!(is_meeting(MINE, own));
    assert!(!is_meeting(REMINDED, own));
    let organizer_only = String::from_utf8(REMINDED.to_vec()).unwrap().replace(
        "END:VEVENT",
        "ORGANIZER:mailto:ada@example.org\r\nEND:VEVENT",
    );
    assert!(!is_meeting(organizer_only.as_bytes(), own));
    assert!(names_people(organizer_only.as_bytes()));
    assert!(is_meeting(organizer_only.as_bytes(), "lee@example.org"));
    let bare = without_organizer(organizer_only.as_bytes()).unwrap();
    assert!(!names_people(&bare));
    assert!(!String::from_utf8(bare).unwrap().contains("ORGANIZER"));
    assert!(is_meeting(b"not a calendar", own));
}

#[test]
fn calendar_copy_check_compares_what_was_sent() {
    use crate::calendar::transfer::same_copy;
    assert!(same_copy(REMINDED, REMINDED));
    let text = String::from_utf8(REMINDED.to_vec()).unwrap();
    // Rewritten by servers, not compared.
    let restamped = text.replace("DTSTAMP:", "X-SERVER:1\r\nDTSTAMP:");
    assert!(same_copy(REMINDED, restamped.as_bytes()));
    // Compared: times, reminders, text.
    for (from, to) in [
        ("TRIGGER:-PT15M", "TRIGGER:-PT5M"),
        ("SUMMARY:Dentist", "SUMMARY:Dentist!"),
    ] {
        assert!(text.contains(from), "{from}");
        assert!(
            !same_copy(REMINDED, text.replace(from, to).as_bytes()),
            "{from}"
        );
    }
    let no_alarm = text
        .split("BEGIN:VALARM")
        .next()
        .map(|head| format!("{head}END:VEVENT\r\nEND:VCALENDAR\r\n"))
        .unwrap();
    assert!(!same_copy(REMINDED, no_alarm.as_bytes()));
    // A changed day left out.
    assert!(!same_copy(DAY_WITH_PEOPLE, SERIES));
    assert!(!same_copy(REMINDED, b"junk"));
}

#[test]
fn calendar_copy_leaves_out_client_state_and_names_a_shared_calendar() {
    use crate::calendar::transfer::{copy_as_own, origin_note};
    let text = String::from_utf8(REMINDED.to_vec()).unwrap().replace(
        "TRIGGER:-PT15M",
        "TRIGGER:-PT15M\r\nACKNOWLEDGED:20261101T000000Z\r\nX-MOZ-LASTACK:20261101T000000Z",
    );
    let text = text.replace(
        "END:VALARM",
        "END:VALARM\r\nX-MOZ-RECEIVED-SEQUENCE:2\r\nREQUEST-STATUS:2.0;Success",
    );
    let copy = String::from_utf8(copy_as_own(text.as_bytes(), "new-1", 0, None).unwrap()).unwrap();
    for gone in [
        "ACKNOWLEDGED",
        "X-MOZ-LASTACK",
        "X-MOZ-RECEIVED",
        "REQUEST-STATUS",
    ] {
        assert!(!copy.contains(gone), "{gone}: {copy}");
    }
    assert!(copy.contains("TRIGGER:-PT15M"));
    let note = origin_note("Team", "ada@example.org", "2026-11-24", true);
    assert!(
        note.contains("\"Team\" shared with the account ada@example.org"),
        "{note}"
    );
}

#[test]
fn calendar_move_plan_is_decided_in_one_place() {
    use crate::calendar::transfer::{move_plan, MovePlan};
    assert_eq!(move_plan(true, false), MovePlan::ServerMoveThenCopy);
    assert_eq!(move_plan(true, true), MovePlan::ServerMoveOnly);
    assert_eq!(move_plan(false, false), MovePlan::CopyThenRemove);
    // Decision 6: a meeting never moves to another account.
    assert_eq!(move_plan(false, true), MovePlan::NotAllowed);
}
