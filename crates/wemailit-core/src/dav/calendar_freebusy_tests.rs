//! Busy times for the Scheduling Assistant against the DAV fake
//! (`calendar::freebusy`, `engine/calendar_freebusy.rs`): only through the
//! person's own account, only people on the account's own mail server
//! named, only busy times answered, and every way the calendar service can
//! fail is an outcome.

use super::*;
use crate::calendar::freebusy::{BusyKind, FreeBusy, FreeBusyOutcome, FreeBusyQuery, PersonState};

const FROM: i64 = 1_796_256_000; // 2026-12-03T00:00:00Z
const H: i64 = 3_600;

/// An engine with one calendar found; its id.
async fn with_calendar() -> (Env, crate::model::DavCollectionId) {
    let env = env(DavState::default()).await;
    env.dav.add_collection(DavKind::Calendar, "work", "Work");
    sync_calendars_now(&env).await;
    let list = env.handle.calendars().await.unwrap();
    let id = list.accounts[0].calendars[0].id;
    (env, id)
}

fn query(calendar: crate::model::DavCollectionId, people: &[&str]) -> FreeBusyQuery {
    FreeBusyQuery {
        calendar,
        people: people.iter().map(|p| (*p).to_owned()).collect(),
        from: FROM,
        to: FROM + 24 * H,
    }
}

fn posts(env: &Env) -> Vec<String> {
    env.dav
        .log()
        .into_iter()
        .filter(|l| l.method == "POST")
        .map(|l| l.body)
        .collect()
}

fn states(found: &FreeBusy) -> Vec<(&str, PersonState)> {
    found
        .people
        .iter()
        .map(|p| (p.address.as_str(), p.state))
        .collect()
}

#[tokio::test]
async fn busy_times_come_back_and_nothing_else() {
    let (env, calendar) = with_calendar().await;
    env.dav.with(|s| {
        s.free_busy.insert(
            USER.into(),
            "FREEBUSY:20261203T090000Z/20261203T100000Z\r\n".into(),
        );
        // A server that says more than busy times: none of it may come back.
        s.free_busy.insert(
            "lee@example.org".into(),
            "SUMMARY:Secret Board Meeting\r\nLOCATION:Room 42\r\n\
             DESCRIPTION:Private notes\r\n\
             FREEBUSY;FBTYPE=BUSY:20261203T130000Z/20261203T143000Z\r\n\
             FREEBUSY;FBTYPE=BUSY-TENTATIVE:20261203T150000Z/PT1H\r\n\
             FREEBUSY;FBTYPE=BUSY-UNAVAILABLE:20261203T170000Z/20261203T190000Z\r\n"
                .into(),
        );
    });
    env.dav.clear_log();
    let found = env
        .handle
        .calendar_free_busy(query(
            calendar,
            &[
                "Lee@example.org",
                "nobody@example.org",
                "mira@harbour-hall.example.net",
            ],
        ))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::Answered);
    assert_eq!(
        states(&found),
        vec![
            (USER, PersonState::Known),
            ("Lee@example.org", PersonState::Known),
            ("nobody@example.org", PersonState::NotKnown),
            ("mira@harbour-hall.example.net", PersonState::Outside),
        ]
    );
    assert!(found.people[0].you);
    assert_eq!(
        found.people[0]
            .busy
            .iter()
            .map(|b| (b.start, b.end, b.kind))
            .collect::<Vec<_>>(),
        vec![(FROM + 9 * H, FROM + 10 * H, BusyKind::Busy)]
    );
    assert_eq!(
        found.people[1]
            .busy
            .iter()
            .map(|b| (b.start, b.end, b.kind))
            .collect::<Vec<_>>(),
        vec![
            (FROM + 13 * H, FROM + 14 * H + 1800, BusyKind::Busy),
            (FROM + 15 * H, FROM + 16 * H, BusyKind::Tentative),
            (FROM + 17 * H, FROM + 19 * H, BusyKind::Away),
        ]
    );
    let json = serde_json::to_string(&found).unwrap();
    for secret in ["Secret", "Room 42", "Private"] {
        assert!(!json.contains(secret), "{secret} leaked");
    }
    // One question, as the account, naming only the people on its own
    // mail server: the outside address never left.
    let asked = posts(&env);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains(&format!("ORGANIZER:mailto:{USER}\r\n")));
    assert!(asked[0].contains(&format!("ATTENDEE:mailto:{USER}\r\n")));
    assert!(asked[0].contains("ATTENDEE:mailto:Lee@example.org\r\n"));
    assert!(asked[0].contains("ATTENDEE:mailto:nobody@example.org\r\n"));
    assert!(!asked[0].contains("harbour-hall"));
    let outbox = env
        .dav
        .log()
        .into_iter()
        .find(|l| l.method == "POST")
        .unwrap();
    assert_eq!(outbox.path, crate::dav::fake::OUTBOX);
    assert_eq!(
        outbox.content_type.as_deref(),
        Some("text/calendar; charset=utf-8")
    );
}

#[tokio::test]
async fn a_service_without_busy_times_is_not_offered() {
    let (env, calendar) = with_calendar().await;
    // No schedule outbox named: nothing is posted.
    env.dav.with(|s| s.schedule_outbox = false);
    env.dav.clear_log();
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::NotOffered);
    assert_eq!(posts(&env).len(), 0);
    assert_eq!(
        states(&found),
        vec![
            (USER, PersonState::NotKnown),
            ("lee@example.org", PersonState::NotKnown)
        ]
    );
    // The outbox refuses the question.
    env.dav.with(|s| s.schedule_outbox = true);
    for status in [403, 404, 405, 415, 501] {
        env.dav.with(|s| s.refuse_free_busy = Some(status));
        let found = env
            .handle
            .calendar_free_busy(query(calendar, &["lee@example.org"]))
            .await
            .unwrap();
        assert_eq!(found.outcome, FreeBusyOutcome::NotOffered, "{status}");
    }
    // A redirect is never followed: not offered, nothing sent elsewhere.
    env.dav.with(|s| s.refuse_free_busy = None);
    env.dav.canned(
        "POST",
        crate::dav::fake::OUTBOX,
        Canned::redirect("https://elsewhere.example/outbox/"),
    );
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::NotOffered);
    // An answer that is not a schedule response.
    env.dav.canned(
        "POST",
        crate::dav::fake::OUTBOX,
        Canned::xml(200, "<html>hello</html>"),
    );
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::NotOffered);
}

#[tokio::test]
async fn failures_of_the_service_are_outcomes() {
    let (env, calendar) = with_calendar().await;
    env.dav.with(|s| s.refuse_free_busy = Some(500));
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::Unavailable);
    // The question itself refused with 401: the sign-in, not an error.
    env.dav.with(|s| s.refuse_free_busy = Some(401));
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::SignInRefused);
    env.dav.with(|s| {
        s.refuse_free_busy = None;
        s.password = "changed".into();
    });
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::SignInRefused);
    assert!(found
        .people
        .iter()
        .all(|p| p.state == PersonState::NotKnown && p.busy.is_empty()));
}

#[tokio::test]
async fn an_address_beyond_ascii_is_asked_without_failing() {
    let (env, calendar) = with_calendar().await;
    env.dav.with(|s| {
        s.free_busy.insert(
            "почта@example.org".into(),
            "FREEBUSY:20261203T090000Z/20261203T100000Z\r\n".into(),
        );
    });
    let found = env
        .handle
        .calendar_free_busy(query(calendar, &["почта@example.org"]))
        .await
        .unwrap();
    assert_eq!(found.outcome, FreeBusyOutcome::Answered);
    assert_eq!(found.people[1].address, "почта@example.org");
    assert_eq!(found.people[1].state, PersonState::Known);
}

#[tokio::test]
async fn a_bad_question_is_refused_before_anything_is_asked() {
    let (env, calendar) = with_calendar().await;
    env.dav.clear_log();
    let mut q = query(calendar, &["lee@example.org"]);
    q.to = q.from;
    let e = env.handle.calendar_free_busy(q).await.unwrap_err();
    assert_eq!(e.code, crate::ErrorCode::InvalidInput);
    let mut q = query(calendar, &["lee@example.org"]);
    q.to = q.from + crate::calendar::freebusy::MAX_FREE_BUSY_SECONDS + 1;
    let e = env.handle.calendar_free_busy(q).await.unwrap_err();
    assert_eq!(e.code, crate::ErrorCode::InvalidInput);
    let e = env
        .handle
        .calendar_free_busy(query(calendar, &["lee@example.org\r\nSUMMARY:x"]))
        .await
        .unwrap_err();
    assert_eq!(e.code, crate::ErrorCode::InvalidInput);
    let many: Vec<String> = (0..=crate::calendar::freebusy::MAX_FREE_BUSY_PEOPLE)
        .map(|i| format!("p{i}@example.org"))
        .collect();
    let e = env
        .handle
        .calendar_free_busy(FreeBusyQuery {
            people: many,
            ..query(calendar, &[])
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, crate::ErrorCode::InvalidInput);
    // A calendar that is not the person's: not found, nothing asked.
    let e = env
        .handle
        .calendar_free_busy(query(crate::model::DavCollectionId(calendar.0 + 999), &[]))
        .await
        .unwrap_err();
    assert_eq!(e.code, crate::ErrorCode::NotFound);
    assert!(env.dav.log().is_empty());
}
