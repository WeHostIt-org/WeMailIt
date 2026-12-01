//! Moving and copying events between calendars (calendar-next decisions 5
//! to 7) against the DAV fake: the server's `MOVE` with a copy under
//! Recently Deleted first, copy-check-remove when the server does not move,
//! meetings, read-only calendars, a stop half way, and Copy To My Calendar.

use super::*;
use crate::calendar::transfer::{EventTransfer, HalfDone, MoveWay, TransferMode};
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
        copy: Some(_),
    } = answer
    else {
        panic!("{answer:?}");
    };
    let moves = requests(&env, "MOVE");
    assert_eq!(moves.len(), 1);
    assert_eq!(moves[0].if_match.as_deref(), Some(rev.as_str()));
    assert_eq!(moves[0].overwrite.as_deref(), Some("F"));
    assert!(moves[0]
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
    // The copy kept first is under Recently Deleted.
    let deleted = env.handle.deleted_calendar_events().await.unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].calendar, c.work);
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
                copy: Some(_)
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
    // One Recently Deleted copy (the refused MOVE's was dropped again).
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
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
        .transfer_calendar_event(id, home, TransferMode::Move, Some(rev))
        .await
        .unwrap();
    let EventTransfer::Half {
        event: Some(_),
        original,
        why: HalfDone::RemovalUnanswered,
        copy: Some(_),
    } = answer
    else {
        panic!("{answer:?}");
    };
    assert_eq!(original, id);
    // Nothing lost: it is in both calendars, and a copy is kept.
    assert!(on_server(&env, &c.work_path, "dentist.ics").is_some());
    assert!(on_server(&env, &home_path, "dentist.ics").is_some());
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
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

#[test]
fn calendar_move_plan_is_decided_in_one_place() {
    use crate::calendar::transfer::{move_plan, MovePlan};
    assert_eq!(move_plan(true, false), MovePlan::ServerMoveThenCopy);
    assert_eq!(move_plan(true, true), MovePlan::ServerMoveOnly);
    assert_eq!(move_plan(false, false), MovePlan::CopyThenRemove);
    // Decision 6: a meeting never moves to another account.
    assert_eq!(move_plan(false, true), MovePlan::NotAllowed);
}
