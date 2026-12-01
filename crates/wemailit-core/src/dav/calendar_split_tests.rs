//! "This One And All After It" against the DAV fake: the new series first
//! (written where nothing is, read back and compared), then the original
//! ended over the version read; every refusal or missing answer on the way,
//! and what the person is shown then.

use super::*;
use crate::calendar::meeting::SendGate;
use crate::calendar::transfer::{HalfDone, Place, SeriesSplit, TransferChoice, TransferResolved};

const DAY: i64 = 86_400;

/// The series `SERIES` ("Standup", Mondays 09:00 Berlin), its version and
/// fields, and the frame time of Monday 16 November.
async fn standup(env: &Env) -> (Cals, CalendarEventId, String, EventFields, i64) {
    let c = cals(env, &[("standup.ics", SERIES)]).await;
    let found = find(env, "Standup").await;
    let (id, occ) = found.iter().copied().min_by_key(|(_, k)| *k).unwrap();
    let editor = env.handle.calendar_event_editor(id, None).await.unwrap();
    (c, id, editor.revision.unwrap(), editor.fields.unwrap(), occ)
}

/// The series' fields from 16 November on, an hour later.
fn later(base: &EventFields) -> EventFields {
    let mut f = base.clone();
    f.start_date = "2026-11-16".into();
    f.end_date = "2026-11-16".into();
    f.start_time = "10:00".into();
    f.end_time = "10:15".into();
    f
}

async fn split(
    env: &Env,
    id: CalendarEventId,
    occ: i64,
    rev: &str,
    base: &EventFields,
    fields: EventFields,
) -> Result<SeriesSplit, crate::error::MailError> {
    env.handle
        .split_calendar_series(
            id,
            occ,
            rev.to_owned(),
            base.clone(),
            fields,
            SendGate::unlimited(),
        )
        .await
}

/// The items of the calendar at `path` other than `standup.ics`.
fn new_items(env: &Env, path: &str) -> Vec<String> {
    env.dav.with(|s| {
        s.collections
            .iter()
            .find(|c| c.path == path)
            .unwrap()
            .items
            .iter()
            .filter(|(k, _)| k.as_str() != "standup.ics")
            .map(|(_, (_, body))| String::from_utf8(body.clone()).unwrap())
            .collect()
    })
}

#[tokio::test]
async fn split_writes_the_new_series_first_then_ends_the_original() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    env.dav.clear_log();
    let answer = split(&env, id, occ, &rev, &base, later(&base))
        .await
        .unwrap();
    let SeriesSplit::Split { event: Some(new) } = answer else {
        panic!("{answer:?}");
    };
    // The new series where nothing is, then the original over the version
    // read; nothing deleted.
    let w = writes(&env);
    assert_eq!(w.len(), 2, "{w:?}");
    assert_eq!(w[0].method, "PUT");
    assert_eq!(w[0].if_none_match.as_deref(), Some("*"));
    assert_ne!(w[0].path, format!("{}standup.ics", c.work_path));
    assert_eq!(w[1].path, format!("{}standup.ics", c.work_path));
    assert_eq!(w[1].if_match.as_deref(), Some(rev.as_str()));
    let old = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(old.contains("RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261116T075959Z\r\n"));
    assert!(old.contains("EXDATE;TZID=Europe/Berlin:20261102T090000"));
    assert!(old.contains("RECURRENCE-ID;TZID=Europe/Berlin:20261109T090000"));
    let added = new_items(&env, &c.work_path);
    assert_eq!(added.len(), 1);
    let n = &added[0];
    assert!(n.contains("DTSTART;TZID=Europe/Berlin:20261116T100000\r\n"));
    assert!(n.contains("DTEND;TZID=Europe/Berlin:20261116T101500\r\n"));
    assert!(!n.contains("standup-1"));
    assert!(!n.contains("EXDATE"));
    assert!(!n.contains("RECURRENCE-ID"));
    // Here: 16, 23 and 30 November are the new series' at 10:00; the old
    // series has no day from the split on.
    let now = find(&env, "Standup").await;
    assert_eq!(now.len(), 3);
    assert!(now.iter().all(|(e, _)| *e == new));
    assert!(now.iter().any(|(_, k)| *k == occ + 3600));
    let editor = env.handle.calendar_event_editor(new, None).await.unwrap();
    assert_eq!(editor.fields.unwrap().start_time, "10:00");
    // Finished: nothing kept under Recently Deleted, nothing open.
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
async fn split_at_the_first_day_changes_the_whole_series() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    let first = occ - 4 * 7 * DAY;
    let mut f = base.clone();
    f.start_time = "10:00".into();
    f.end_time = "10:15".into();
    env.dav.clear_log();
    let answer = split(&env, id, first, &rev, &base, f).await.unwrap();
    assert!(
        matches!(answer, SeriesSplit::Split { event: Some(_) }),
        "{answer:?}"
    );
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].if_match.as_deref(), Some(rev.as_str()));
    assert!(new_items(&env, &c.work_path).is_empty());
    let old = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(old.contains("DTSTART;TZID=Europe/Berlin:20261019T100000"));
    assert!(!old.contains("UNTIL"));
}

#[tokio::test]
async fn split_refuses_a_meeting_and_a_stale_version_without_writing() {
    let env = env(DavState::default()).await;
    let meeting = String::from_utf8(SERIES.to_vec()).unwrap().replacen(
        "SUMMARY:Standup\r\n",
        "SUMMARY:Standup\r\nORGANIZER:mailto:ada@example.org\r\n\
         ATTENDEE:mailto:ben@example.org\r\n",
        1,
    );
    let c = cals(&env, &[("standup.ics", meeting.as_bytes())]).await;
    let (id, occ) = find(&env, "Standup").await[0];
    let editor = env.handle.calendar_event_editor(id, None).await.unwrap();
    let base = editor.fields.unwrap();
    env.dav.clear_log();
    let e = split(
        &env,
        id,
        occ,
        &editor.revision.unwrap(),
        &base,
        base.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(code(e), ErrorCode::Refused);
    // A version that is not the stored one: the series as it is now.
    let e2 = split(&env, id, occ, "\"old\"", &base, base.clone())
        .await
        .unwrap();
    assert!(matches!(e2, SeriesSplit::Changed(Some(_))), "{e2:?}");
    assert!(writes(&env).is_empty());
    assert!(new_items(&env, &c.work_path).is_empty());
}

#[tokio::test]
async fn split_whose_new_series_is_refused_changes_nothing() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    env.dav
        .with(|s| s.refuse_type = Some(("text/calendar".into(), 507)));
    let e = split(&env, id, occ, &rev, &base, later(&base)).await;
    assert!(e.is_err(), "{e:?}");
    env.dav.with(|s| s.refuse_type = None);
    assert_eq!(
        on_server(&env, &c.work_path, "standup.ics")
            .unwrap()
            .as_bytes(),
        SERIES
    );
    assert!(new_items(&env, &c.work_path).is_empty());
    // Nothing done: nothing kept, nothing open.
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
async fn split_whose_copy_reads_back_differently_keeps_the_original() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    // The server keeps something else than what was sent.
    let other = String::from_utf8(SERIES.to_vec())
        .unwrap()
        .replace("standup-1", "other-1");
    env.dav.with(|s| s.after_put = Some(other.into_bytes()));
    let answer = split(&env, id, occ, &rev, &base, later(&base))
        .await
        .unwrap();
    let SeriesSplit::Half(half) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(half.why, HalfDone::CopyDiffers);
    assert_eq!(half.place, Place::Both);
    assert!(!half.can_remove);
    assert_eq!(half.split_at, Some(occ));
    assert_eq!(half.from_calendar, half.to_calendar);
    // The original was not touched; its copy is kept to put back.
    assert_eq!(
        on_server(&env, &c.work_path, "standup.ics")
            .unwrap()
            .as_bytes(),
        SERIES
    );
    assert!(half.copy.is_some());
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
    let open = env.handle.open_calendar_transfers().await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].split_at, Some(occ));
    assert!(!open[0].can_remove);
    // Keep Both: both stay as they are; the copy is not needed.
    let done = env
        .handle
        .resolve_calendar_transfer(half.id, TransferChoice::KeepBoth)
        .await
        .unwrap();
    assert_eq!(done, TransferResolved::Closed);
    assert!(env
        .handle
        .deleted_calendar_events()
        .await
        .unwrap()
        .is_empty());
    assert_eq!(new_items(&env, &c.work_path).len(), 1);
}

#[tokio::test]
async fn split_whose_original_changed_meanwhile_says_so() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    env.dav.canned(
        "PUT",
        &format!("{}standup.ics", c.work_path),
        crate::dav::fake::Canned::status(412),
    );
    let answer = split(&env, id, occ, &rev, &base, later(&base))
        .await
        .unwrap();
    let SeriesSplit::Half(half) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(half.why, HalfDone::OriginalChanged);
    assert!(!half.can_remove);
    assert!(half.event.is_some());
    assert_eq!(new_items(&env, &c.work_path).len(), 1);
    assert_eq!(
        on_server(&env, &c.work_path, "standup.ics")
            .unwrap()
            .as_bytes(),
        SERIES
    );
}

#[tokio::test]
async fn split_without_an_answer_to_the_end_offers_to_finish_it() {
    let env = env(DavState::default()).await;
    let (c, id, rev, base, occ) = standup(&env).await;
    env.dav.canned(
        "PUT",
        &format!("{}standup.ics", c.work_path),
        crate::dav::fake::Canned::status(500),
    );
    let answer = split(&env, id, occ, &rev, &base, later(&base))
        .await
        .unwrap();
    let SeriesSplit::Half(half) = answer else {
        panic!("{answer:?}");
    };
    // Read again: the original is as it was, the new series as sent.
    assert_eq!(half.why, HalfDone::RemovalUnanswered);
    assert_eq!(half.place, Place::Both);
    assert!(half.can_remove);
    let open = env.handle.open_calendar_transfers().await.unwrap();
    assert_eq!(open.len(), 1);
    assert!(open[0].can_remove);
    // Finish The Split: the original ended, over the version read.
    env.dav.with(|s| s.canned.clear());
    env.dav.clear_log();
    let done = env
        .handle
        .resolve_calendar_transfer(half.id, TransferChoice::RemoveOriginal)
        .await
        .unwrap();
    assert!(matches!(done, TransferResolved::Split { .. }), "{done:?}");
    assert_eq!(writes(&env)[0].if_match.as_deref(), Some(rev.as_str()));
    let old = on_server(&env, &c.work_path, "standup.ics").unwrap();
    assert!(old.contains("UNTIL=20261116T075959Z"));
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
