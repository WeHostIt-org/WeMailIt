//! Calendar round three against the IMAP and DAV fakes: invitations in
//! mail (new, current, updated, cancelled, replies, hostile ones), answers
//! in the calendar, and who is told when a meeting is deleted.

use super::*;
use crate::calendar::meeting::{
    InvitationActions, InvitationAnswer, InvitationKind, InvitationOutcome, ReplyStatus,
    SendBudget, SendGate,
};
use crate::calendar::{MeetingRole, PartStat, RepliesBy};
use crate::model::MessageId;

/// The account's address (the DAV fake's user).
const ME: &str = "ada@example.org";

/// Someone else's meeting as SOGo stores it for the account.
fn copy(seq: u32, me: &str) -> Vec<u8> {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:review-7\r\n\
         DTSTAMP:20261102T080000Z\r\nSEQUENCE:{seq}\r\nSUMMARY:Design Review\r\n\
         DTSTART:20261125T140000Z\r\nDTEND:20261125T150000Z\r\n\
         ORGANIZER;CN=Bo Boss:mailto:boss@example.org\r\n\
         ATTENDEE;PARTSTAT={me}:mailto:{ME}\r\n\
         ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.org\r\n\
         X-UNKNOWN;X-P=1:kept as it is\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
    .into_bytes()
}

/// `copy` that WeMailIt answers for (`SCHEDULE-AGENT=CLIENT`: an outside
/// invitation it added).
fn client_copy(seq: u32, me: &str) -> Vec<u8> {
    String::from_utf8(copy(seq, me))
        .unwrap()
        .replace(
            "ORGANIZER;CN=Bo Boss:",
            "ORGANIZER;CN=Bo Boss;SCHEDULE-AGENT=CLIENT:",
        )
        .into_bytes()
}

/// An invitation (`method`) about `review-7`, version `seq`, starting at
/// `start` (UTC `HHMMSS` on 2026-11-25).
fn invite(method: &str, seq: u32, start: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:other\r\nMETHOD:{method}\r\n\
         BEGIN:VEVENT\r\nUID:review-7\r\nDTSTAMP:20261102T080000Z\r\nSEQUENCE:{seq}\r\n\
         SUMMARY:Design Review\r\nDTSTART:20261125T{start}Z\r\nDTEND:20261125T160000Z\r\n\
         ORGANIZER;CN=Bo Boss:mailto:boss@example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{ME}\r\n\
         ATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.org\r\n\
         ATTACH:https://tracker.example/evil\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nUID:x\r\n\
         END:VTODO\r\nEND:VCALENDAR\r\n"
    )
}

/// A mail from `from` carrying `calendar` (as `text/calendar`).
fn mail(from: &str, message_id: &str, method: &str, calendar: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: Invitation\r\nMessage-ID: <{message_id}>\r\n\
         Date: Mon, 02 Nov 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\nYou are invited.\r\n--b\r\n\
         Content-Type: text/calendar; charset=utf-8; method={method}\r\n\r\n{calendar}\r\n\
         --b--\r\n"
    )
    .into_bytes()
}

/// Delivers `raw` to INBOX, syncs, and answers its id.
async fn deliver(env: &Env, raw: &[u8]) -> MessageId {
    let uid = env.imap.add_raw("INBOX", raw);
    env.handle.sync_account(env.account.id).await.unwrap();
    let folder = env
        .handle
        .list_folders(env.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.name == "INBOX")
        .unwrap()
        .id;
    let page = env
        .handle
        .list_conversations(folder, Paging::first(100))
        .await
        .unwrap();
    for c in page.items {
        let conversation = env.handle.conversation(c.id).await.unwrap();
        if let Some(m) = conversation
            .messages
            .into_iter()
            .find(|m| m.folder_id == folder && m.uid == uid)
        {
            return m.id;
        }
    }
    panic!("message not synced");
}

fn answer(
    answer: PartStat,
    calendar: Option<DavCollectionId>,
    revision: Option<String>,
) -> InvitationAnswer {
    InvitationAnswer {
        answer,
        send_reply: true,
        comment: String::new(),
        calendar,
        revision,
        answer_as_self: false,
    }
}

#[tokio::test]
async fn reading_an_invitation_never_adds_or_sends_and_accepting_adds_it() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let id = deliver(
        &env,
        &mail(
            "Bo Boss <boss@example.org>",
            "i1@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::New);
    assert!(card.sender_matches && card.addressed_to_you && card.actions.answer);
    assert_eq!(card.replies_by, Some(RepliesBy::Wemailit));
    assert_eq!(card.organizer_address.as_deref(), Some("boss@example.org"));
    assert_eq!(card.attendee_count, 2);
    assert_eq!(card.calendars, vec![(c.work, "Work".to_owned())]);
    assert!(writes(&env).is_empty(), "reading writes nothing");
    // A calendar not the owner's is "not found", whatever else.
    assert_eq!(
        env.handle
            .answer_invitation(
                id,
                answer(PartStat::Accepted, Some(DavCollectionId(999_999)), None),
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::NotFound)
    );
    // The read-only calendar is not one to add to.
    assert_eq!(
        env.handle
            .answer_invitation(
                id,
                answer(PartStat::Accepted, Some(c.team), None),
                crate::calendar::meeting::SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    // A comment only goes with an answer WeMailIt sends, and is checked.
    let mut long = answer(PartStat::Accepted, Some(c.work), None);
    long.comment = "x".repeat(501);
    assert!(env
        .handle
        .answer_invitation(id, long, crate::calendar::meeting::SendGate::unlimited())
        .await
        .is_err());
    assert!(writes(&env).is_empty());
    let done = env
        .handle
        .answer_invitation(
            id,
            answer(PartStat::Accepted, Some(c.work), None),
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    // The SMTP server of the test account is not there: the send failed
    // and says so (CR 8), the event is still added, never sent twice.
    assert_eq!(done.reply, ReplyStatus::Failed);
    assert!(done.reply_error.is_some());
    assert!(done.added);
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].method, "PUT");
    assert_eq!(w[0].if_none_match.as_deref(), Some("*"));
    assert!(
        !w[0].path.contains("review-7"),
        "the name is the server's own"
    );
    assert!(w[0].body.contains("SCHEDULE-AGENT=CLIENT"));
    assert!(w[0]
        .body
        .contains(&format!("PARTSTAT=ACCEPTED:mailto:{ME}")));
    assert!(!w[0].body.contains("METHOD:"));
    assert!(!w[0].body.contains("VTODO"));
    assert!(
        w[0].body.contains("ATTACH:https://tracker.example/evil"),
        "kept, never fetched"
    );
    let card = done.card.unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert_eq!(card.your_answer, Some(PartStat::Accepted));
    let event = done.event.unwrap();
    let details = env.handle.calendar_event(event).await.unwrap();
    assert_eq!(details.role, MeetingRole::Attendee);
    assert_eq!(details.my_answer, Some(PartStat::Accepted));
    assert_eq!(details.replies_by, Some(RepliesBy::Wemailit));
}

#[tokio::test]
async fn an_invitation_not_from_its_organizer_is_never_acted_on() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &copy(0, "NEEDS-ACTION"))]).await;
    for (from, raw) in [
        (
            "Bo Boss <boss@example.org.evil>",
            invite("REQUEST", 0, "140000"),
        ),
        ("mallory@example.net", invite("CANCEL", 5, "140000")),
        ("mallory@example.net", invite("REQUEST", 9, "090000")),
    ] {
        let method = if raw.contains("METHOD:CANCEL") {
            "CANCEL"
        } else {
            "REQUEST"
        };
        let id = deliver(
            &env,
            &mail(from, &format!("{from}{method}@x"), method, &raw),
        )
        .await;
        env.dav.clear_log();
        let card = env
            .handle
            .message_invitation(id, None)
            .await
            .unwrap()
            .unwrap();
        assert!(!card.sender_matches);
        assert_eq!(card.actions, InvitationActions::default());
        assert!(card.reason.is_some());
        let rev = card.event.as_ref().and_then(|e| e.revision.clone());
        for result in [
            env.handle
                .answer_invitation(
                    id,
                    answer(PartStat::Accepted, Some(c.work), rev.clone()),
                    crate::calendar::meeting::SendGate::unlimited(),
                )
                .await
                .map(drop),
            env.handle
                .update_from_invitation(id, rev.clone().unwrap_or_default(), true)
                .await
                .map(drop),
            env.handle
                .remove_from_invitation(id, rev.clone().unwrap_or_default(), true)
                .await
                .map(drop),
        ] {
            assert_eq!(result.map_err(code), Err(ErrorCode::Refused));
        }
        assert!(writes(&env).is_empty());
    }
    assert!(on_server(&env, &c.work_path, "review.ics").is_some());
}

#[tokio::test]
async fn a_colleagues_invitation_is_answered_in_the_calendar_by_the_server() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &copy(0, "NEEDS-ACTION"))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "c1@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert_eq!(card.replies_by, Some(RepliesBy::Server));
    let ev = card.event.clone().unwrap();
    // A comment cannot go with an answer the server sends.
    let mut with_comment = answer(PartStat::Accepted, None, ev.revision.clone());
    with_comment.comment = "See you".into();
    assert!(env
        .handle
        .answer_invitation(
            id,
            with_comment,
            crate::calendar::meeting::SendGate::unlimited()
        )
        .await
        .is_err());
    // An old version: nothing written.
    env.dav.clear_log();
    let stale = env
        .handle
        .answer_invitation(
            id,
            answer(PartStat::Accepted, None, Some("\"old\"".into())),
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(stale.outcome, InvitationOutcome::Changed);
    assert!(writes(&env).is_empty());
    let done = env
        .handle
        .answer_invitation(
            id,
            answer(PartStat::Declined, None, ev.revision.clone()),
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert_eq!(
        done.reply,
        ReplyStatus::ByServer,
        "the server tells the organizer"
    );
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].if_match, ev.revision);
    assert!(w[0]
        .body
        .contains(&format!("ATTENDEE;PARTSTAT=DECLINED:mailto:{ME}")));
    assert!(!w[0].body.contains("SCHEDULE-AGENT"), "the server sends");
    assert!(w[0].body.contains("X-UNKNOWN;X-P=1:kept as it is"));
    // Declined: no longer in the calendar views, and kept.
    assert!(find(&env, "Design Review").await.is_empty());
    assert!(on_server(&env, &c.work_path, "review.ics").is_some());
}

#[tokio::test]
async fn an_update_is_applied_only_on_request_and_resets_a_moved_answer() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &client_copy(1, "ACCEPTED"))]).await;
    // An older version than the copy: outdated (CR 4), nothing offered, the
    // copy's newer values shown.
    let old = deliver(
        &env,
        &mail(
            "boss@example.org",
            "u0@x",
            "REQUEST",
            &invite("REQUEST", 0, "120000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(old, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert!(card.outdated);
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.changes.is_some());
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "u2@x",
            "REQUEST",
            &invite("REQUEST", 2, "120000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Update);
    assert!(card.actions.update && !card.actions.answer);
    let changes = card.changes.clone().unwrap();
    assert!(changes.time_changed);
    assert_eq!(card.your_answer, Some(PartStat::Accepted));
    assert!(writes(&env).is_empty(), "nothing changes by itself");
    let rev = card.event.unwrap().revision.unwrap();
    // The fake mail carries no verdict of the mail server: unverified, so
    // the person must confirm (Sec 2).
    assert!(!card.sender_verified);
    assert_eq!(
        env.handle
            .update_from_invitation(id, rev.clone(), false)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::InvalidInput)
    );
    assert!(writes(&env).is_empty());
    let done = env
        .handle
        .update_from_invitation(id, rev.clone(), true)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert_eq!(done.reply, ReplyStatus::NotSent);
    let body = on_server(&env, &c.work_path, "review.ics").unwrap();
    assert!(body.contains("SEQUENCE:2") && body.contains("DTSTART:20261125T120000Z"));
    assert!(body.contains(&format!("PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{ME}")));
    assert!(!body.contains("METHOD:"));
    // Applied: the same mail is the current version now.
    assert_eq!(done.card.unwrap().kind, InvitationKind::Current);
}

#[tokio::test]
async fn a_cancellation_removes_only_on_request_keeping_a_copy_and_telling_nobody() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &copy(0, "ACCEPTED"))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "x1@x",
            "CANCEL",
            &invite("CANCEL", 1, "140000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Cancel);
    assert!(card.actions.remove);
    assert!(writes(&env).is_empty());
    let rev = card.event.unwrap().revision.unwrap();
    let done = env
        .handle
        .remove_from_invitation(id, rev, true)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Deleted);
    assert!(done.deleted.is_some());
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].method, "DELETE");
    assert_eq!(w[0].schedule_reply.as_deref(), Some("F"));
    assert!(on_server(&env, &c.work_path, "review.ics").is_none());
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_answer_to_the_accounts_meeting_is_shown_with_the_tally() {
    let env = env(DavState::default()).await;
    let mine = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:review-7\r\n\
         DTSTAMP:20261101T080000Z\r\nSUMMARY:Design Review\r\n\
         DTSTART:20261125T140000Z\r\nDTEND:20261125T150000Z\r\n\
         ORGANIZER:mailto:{ME}\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.org\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:dee@example.org\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let _c = cals(&env, &[("review.ics", mine.as_bytes())]).await;
    let reply = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n\
                 UID:review-7\r\nDTSTAMP:20261102T080000Z\r\nDTSTART:20261125T140000Z\r\n\
                 ORGANIZER:mailto:ada@example.org\r\n\
                 ATTENDEE;CN=Dee;PARTSTAT=DECLINED:mailto:dee@example.org\r\n\
                 COMMENT:Sorry\\, away\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let id = deliver(&env, &mail("dee@example.org", "r1@x", "REPLY", reply)).await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Reply);
    assert!(card.sender_matches);
    let r = card.reply.unwrap();
    assert_eq!(
        (r.address.as_str(), r.answer),
        ("dee@example.org", PartStat::Declined)
    );
    assert!(!r.recorded);
    assert_eq!((r.tally.accepted, r.tally.waiting), (1, 1));
    assert_eq!(card.actions, InvitationActions::default());
    // The account's own meeting reads as its organizer's.
    let (event, _) = find(&env, "Design Review").await[0];
    let details = env.handle.calendar_event(event).await.unwrap();
    assert_eq!(details.role, MeetingRole::Organizer);
    assert_eq!(details.my_answer, None);
}

#[tokio::test]
async fn deleting_a_meeting_tells_whom_the_person_chose() {
    let env = env(DavState::default()).await;
    let mine = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:test\r\nBEGIN:VEVENT\r\nUID:mine-1\r\n\
         DTSTAMP:20261101T080000Z\r\nSUMMARY:My Meeting\r\n\
         DTSTART:20261126T140000Z\r\nDTEND:20261126T150000Z\r\n\
         ORGANIZER:mailto:{ME}\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:cy@example.org\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let c = cals(
        &env,
        &[
            ("mine.ics", mine.as_bytes()),
            ("review.ics", &copy(0, "ACCEPTED")),
        ],
    )
    .await;
    // The account's meeting, nobody told: attendees marked first, then
    // deleted against the marked version; the copy kept is the original.
    let (m, _) = find(&env, "My Meeting").await[0];
    let rev = env
        .handle
        .calendar_event(m)
        .await
        .unwrap()
        .revision
        .unwrap();
    env.dav.clear_log();
    let gone = env
        .handle
        .delete_calendar_event(
            m,
            None,
            true,
            rev,
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert!(matches!(gone, EventDelete::Deleted { copy: Some(_), .. }));
    let w = writes(&env);
    assert_eq!(
        w.iter().map(|l| l.method.as_str()).collect::<Vec<_>>(),
        vec!["PUT", "DELETE"]
    );
    assert!(w[0]
        .body
        .contains("SCHEDULE-AGENT=NONE:mailto:cy@example.org"));
    assert!(on_server(&env, &c.work_path, "mine.ics").is_none());
    // Someone else's meeting: told, the server sends the decline.
    let (r, _) = find(&env, "Design Review").await[0];
    let details = env.handle.calendar_event(r).await.unwrap();
    assert_eq!(details.replies_by, Some(RepliesBy::Server));
    env.dav.clear_log();
    env.handle
        .delete_calendar_event(
            r,
            None,
            true,
            details.revision.unwrap(),
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].schedule_reply.as_deref(), Some("T"));
    assert_eq!(env.handle.deleted_calendar_events().await.unwrap().len(), 2);
}

#[tokio::test]
async fn answering_in_the_calendar_and_its_checks() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &copy(0, "NEEDS-ACTION"))]).await;
    let (r, _) = find(&env, "Design Review").await[0];
    let details = env.handle.calendar_event(r).await.unwrap();
    assert_eq!(details.my_answer, Some(PartStat::NeedsAction));
    let rev = details.revision.unwrap();
    env.dav.clear_log();
    // Not an answer a person gives.
    assert!(env
        .handle
        .answer_calendar_event(
            r,
            PartStat::Delegated,
            rev.clone(),
            true,
            crate::calendar::meeting::SendGate::unlimited()
        )
        .await
        .is_err());
    let stale = env
        .handle
        .answer_calendar_event(
            r,
            PartStat::Tentative,
            "\"old\"".into(),
            true,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(
        stale.outcome,
        crate::calendar::meeting::AnswerOutcome::Changed
    );
    assert!(writes(&env).is_empty());
    // Nobody told: WeMailIt answers for this event from now on.
    let done = env
        .handle
        .answer_calendar_event(
            r,
            PartStat::Tentative,
            rev,
            false,
            crate::calendar::meeting::SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(done.reply, ReplyStatus::NotSent);
    let body = on_server(&env, &c.work_path, "review.ics").unwrap();
    assert!(body.contains("SCHEDULE-AGENT=CLIENT"));
    assert!(body.contains(&format!("PARTSTAT=TENTATIVE:mailto:{ME}")));
    let range = find(&env, "Design Review").await;
    assert_eq!(range.len(), 1);
    // The account's own events cannot be answered.
    let (holiday, _) = find(&env, "Dentist").await[0];
    assert!(env
        .handle
        .answer_calendar_event(
            holiday,
            PartStat::Accepted,
            "\"r\"".into(),
            true,
            crate::calendar::meeting::SendGate::unlimited()
        )
        .await
        .is_err());
}

/// A sending budget for tests: `left` more people, every count recorded.
pub(super) struct Budget {
    left: std::sync::Mutex<u32>,
    pub(super) counted: std::sync::Mutex<Vec<u32>>,
}

impl SendBudget for Budget {
    fn check(&self, people: u32) -> bool {
        *self.left.lock().unwrap() >= people
    }
    fn count(&self, people: u32) {
        let mut left = self.left.lock().unwrap();
        *left = left.saturating_sub(people);
        self.counted.lock().unwrap().push(people);
    }
}

pub(super) fn budget(left: u32) -> (std::sync::Arc<Budget>, SendGate) {
    let b = std::sync::Arc::new(Budget {
        left: std::sync::Mutex::new(left),
        counted: std::sync::Mutex::new(Vec::new()),
    });
    (b.clone(), SendGate::new(b))
}

/// `raw` with an `Authentication-Results` header on top, from `server`.
fn verified(raw: &[u8], server: &str, result: &str) -> Vec<u8> {
    let mut out = format!("Authentication-Results: {server}; {result}\r\n").into_bytes();
    out.extend_from_slice(raw);
    out
}

#[tokio::test]
async fn a_sender_is_verified_only_by_the_accounts_own_server() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &client_copy(1, "ACCEPTED"))]).await;
    let host = env.account.config.imap.host.clone();
    let raw = mail(
        "boss@example.org",
        "v2@x",
        "REQUEST",
        &invite("REQUEST", 2, "120000"),
    );
    let good = deliver(
        &env,
        &verified(&raw, &host, "dkim=pass header.d=example.org; dmarc=pass"),
    )
    .await;
    let card = env
        .handle
        .message_invitation(good, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.sender_verified);
    // A verdict another server wrote is not trusted.
    let raw = mail(
        "boss@example.org",
        "v3@x",
        "REQUEST",
        &invite("REQUEST", 2, "120000"),
    );
    let forged = deliver(&env, &verified(&raw, "evil.example", "dmarc=pass")).await;
    let card2 = env
        .handle
        .message_invitation(forged, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!card2.sender_verified);
    // Verified: no confirmation needed.
    let rev = card.event.unwrap().revision.unwrap();
    let done = env
        .handle
        .update_from_invitation(good, rev, false)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert!(on_server(&env, &c.work_path, "review.ics")
        .unwrap()
        .contains("SEQUENCE:2"));
}

#[tokio::test]
async fn a_mail_with_two_senders_is_never_acted_on() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &copy(0, "NEEDS-ACTION"))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org, mallory@example.net",
            "two@x",
            "CANCEL",
            &invite("CANCEL", 1, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!card.sender_matches);
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("more than one sender"));
}

#[tokio::test]
async fn declining_a_new_invitation_without_a_reply_says_nothing_was_added() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "d1@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let mut no_reply = answer(PartStat::Declined, None, None);
    no_reply.send_reply = false;
    let done = env
        .handle
        .answer_invitation(id, no_reply, SendGate::unlimited())
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::NotAdded);
    assert_eq!(done.reply, ReplyStatus::NotSent);
    assert!(!done.added && done.event.is_none());
    assert!(writes(&env).is_empty());
    // With a reply that cannot be sent (no SMTP here): not added, failed.
    let done = env
        .handle
        .answer_invitation(
            id,
            answer(PartStat::Declined, None, None),
            SendGate::unlimited(),
        )
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::NotAdded);
    assert_eq!(done.reply, ReplyStatus::Failed);
}

#[tokio::test]
async fn the_copy_is_looked_for_on_the_server_and_in_hidden_calendars() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    // The server holds the account's copy; this store has not synced it.
    env.dav
        .put_item(&c.work_path, "review.ics", &copy(0, "NEEDS-ACTION"));
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "s1@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Current, "not new: CR 2, Sec 11");
    assert!(card.event.is_some());
    assert!(card.actions.answer);
    // In a hidden calendar: found, nothing offered, the reason names it.
    env.handle.set_calendar_shown(c.work, false).await.unwrap();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert!(card.event.is_none());
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("Work"));
}

#[tokio::test]
async fn a_shared_calendars_copy_is_never_the_accounts_own() {
    let env = env(DavState::default()).await;
    let shared = env.dav.add_collection(DavKind::Calendar, "boss", "Boss");
    env.dav.with(|s| {
        s.collections
            .iter_mut()
            .find(|c| c.path == shared)
            .unwrap()
            .owner = Some("/SOGo/dav/boss@example.org/".into());
    });
    env.dav
        .put_item(&shared, "review.ics", &copy(0, "NEEDS-ACTION"));
    let c = cals(&env, &[]).await;
    let list = env.handle.calendars().await.unwrap();
    let boss = list.accounts[0]
        .calendars
        .iter()
        .find(|x| x.name == "Boss")
        .unwrap()
        .id;
    env.handle.set_calendar_shown(boss, true).await.unwrap();
    sync_calendars_now(&env).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "sh@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    // Not the colleague's copy: the account's own calendars only.
    assert_eq!(card.kind, InvitationKind::New);
    assert!(card.event.is_none());
    assert_eq!(card.calendars, vec![(c.work, "Work".to_owned())]);
    // Answering the colleague's copy from the calendar is refused.
    let (theirs, _) = find(&env, "Design Review").await[0];
    let rev = env
        .handle
        .calendar_event(theirs)
        .await
        .unwrap()
        .revision
        .unwrap();
    env.dav.clear_log();
    assert_eq!(
        env.handle
            .answer_calendar_event(theirs, PartStat::Accepted, rev, true, SendGate::unlimited())
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_removed_events_old_invitation_is_not_new_again() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &copy(0, "ACCEPTED"))]).await;
    let cancel = deliver(
        &env,
        &mail(
            "boss@example.org",
            "rm1@x",
            "CANCEL",
            &invite("CANCEL", 1, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(cancel, None)
        .await
        .unwrap()
        .unwrap();
    let rev = card.event.unwrap().revision.unwrap();
    env.handle
        .remove_from_invitation(cancel, rev, true)
        .await
        .unwrap();
    let old = deliver(
        &env,
        &mail(
            "boss@example.org",
            "rm0@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(old, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::New);
    assert!(!card.actions.answer);
    assert!(card.reason.unwrap().contains("Recently Deleted"));
    // A newer invitation (invited again) is new.
    let again = deliver(
        &env,
        &mail(
            "boss@example.org",
            "rm2@x",
            "REQUEST",
            &invite("REQUEST", 2, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(again, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.actions.answer);
}

#[tokio::test]
async fn an_older_cancellation_never_removes_a_later_invitation() {
    let env = env(DavState::default()).await;
    let later = String::from_utf8(copy(1, "ACCEPTED"))
        .unwrap()
        .replace("DTSTAMP:20261102T080000Z", "DTSTAMP:20261103T080000Z");
    let _c = cals(&env, &[("review.ics", later.as_bytes())]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "oc@x",
            "CANCEL",
            &invite("CANCEL", 1, "140000"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!card.actions.remove);
    assert!(card.reason.unwrap().contains("older"));
}

#[tokio::test]
async fn a_new_day_of_a_series_you_do_not_have_is_its_own_event() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let day = invite("REQUEST", 0, "140000").replace(
        "DTSTART:20261125T140000Z",
        "RECURRENCE-ID:20261125T130000Z\r\nDTSTART:20261125T140000Z",
    );
    let id = deliver(&env, &mail("boss@example.org", "od@x", "REQUEST", &day)).await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.occurrence);
    assert_eq!(card.kind, InvitationKind::New);
    assert!(card.actions.answer, "decision 10");
    let mut accept = answer(PartStat::Accepted, Some(c.work), None);
    accept.send_reply = false;
    let done = env
        .handle
        .answer_invitation(id, accept, SendGate::unlimited())
        .await
        .unwrap();
    assert!(done.added);
    assert!(done.event.is_some());
    assert_eq!(find(&env, "Design Review").await.len(), 1);
}

#[tokio::test]
async fn answers_wemailit_sends_are_checked_against_the_sending_limits() {
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "g1@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let (spent, none_left) = budget(0);
    assert_eq!(
        env.handle
            .answer_invitation(
                id,
                answer(PartStat::Accepted, Some(c.work), None),
                none_left
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::TooLarge)
    );
    assert!(
        writes(&env).is_empty(),
        "checked before anything is written"
    );
    assert!(spent.counted.lock().unwrap().is_empty());
    // Not sending needs no room.
    let (spent, none_left) = budget(0);
    let mut quiet = answer(PartStat::Accepted, Some(c.work), None);
    quiet.send_reply = false;
    let done = env
        .handle
        .answer_invitation(id, quiet, none_left)
        .await
        .unwrap();
    assert!(done.added);
    assert!(spent.counted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_answer_the_server_sends_needs_no_room_in_the_limits() {
    // CR 18: a colleague's meeting, answered by the server.
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &copy(0, "NEEDS-ACTION"))]).await;
    let (r, _) = find(&env, "Design Review").await[0];
    let rev = env
        .handle
        .calendar_event(r)
        .await
        .unwrap()
        .revision
        .unwrap();
    let (spent, none_left) = budget(0);
    let done = env
        .handle
        .answer_calendar_event(r, PartStat::Accepted, rev, true, none_left)
        .await
        .unwrap();
    assert_eq!(done.reply, ReplyStatus::ByServer);
    assert!(spent.counted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn meetings_count_everyone_told_against_the_sending_limits() {
    // Sec 3 and 9: create, update, delete with `tell`, restore.
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let mut fields = crate::calendar::edit::EventFields {
        summary: "Planning".into(),
        start_date: "2026-11-25".into(),
        start_time: "10:00".into(),
        end_date: "2026-11-25".into(),
        end_time: "11:00".into(),
        start_zone: Some("UTC".into()),
        end_zone: Some("UTC".into()),
        attendees: vec!["cy@example.org".into(), "dee@example.org".into()],
        ..crate::calendar::edit::EventFields::default()
    };
    let (_, small) = budget(1);
    env.dav.clear_log();
    assert_eq!(
        env.handle
            .create_calendar_event(c.work, fields.clone(), small)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::TooLarge)
    );
    assert!(writes(&env).is_empty());
    let (spent, gate) = budget(100);
    let made = env
        .handle
        .create_calendar_event(c.work, fields.clone(), gate.clone())
        .await
        .unwrap();
    let crate::calendar::write::EventWrite::Saved {
        editor: Some(editor),
        ..
    } = made
    else {
        panic!("not saved");
    };
    assert!(editor.sends_updates);
    assert_eq!(*spent.counted.lock().unwrap(), vec![2]);
    // A change of the title only: everyone may still be told.
    let base = editor.fields.clone().unwrap();
    fields = base.clone();
    fields.summary = "Planning, again".into();
    env.handle
        .update_calendar_event(
            editor.event,
            None,
            editor.revision.clone().unwrap(),
            base,
            fields,
            gate.clone(),
        )
        .await
        .unwrap();
    assert_eq!(*spent.counted.lock().unwrap(), vec![2, 2]);
    // Deleting it with everyone told, then putting it back.
    let (event, _) = find(&env, "Planning, again").await[0];
    let rev = env
        .handle
        .calendar_event(event)
        .await
        .unwrap()
        .revision
        .unwrap();
    let gone = env
        .handle
        .delete_calendar_event(event, None, true, rev, true, gate.clone())
        .await
        .unwrap();
    assert!(matches!(gone, EventDelete::Deleted { .. }));
    assert_eq!(*spent.counted.lock().unwrap(), vec![2, 2, 2]);
    let copies = env.handle.deleted_calendar_events().await.unwrap();
    // Meetings D6: the list says who Put Back invites again, and putting
    // it back without Put Back And Invite Again is refused, nothing written
    // or counted.
    assert_eq!(copies[0].people, 2);
    assert!(!copies[0].invited);
    env.dav.clear_log();
    assert_eq!(
        env.handle
            .restore_calendar_events(vec![copies[0].id], false, gate.clone())
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::InvalidInput)
    );
    assert!(writes(&env).is_empty());
    assert_eq!(*spent.counted.lock().unwrap(), vec![2, 2, 2]);
    env.handle
        .restore_calendar_events(vec![copies[0].id], true, gate)
        .await
        .unwrap();
    assert_eq!(*spent.counted.lock().unwrap(), vec![2, 2, 2, 2]);
}
#[tokio::test]
async fn a_copy_the_server_schedules_is_updated_by_the_server_only() {
    // CR 20: Update My Calendar is not offered, so nothing is written that
    // could make the server send an answer.
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &copy(1, "ACCEPTED"))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "su@x",
            "REQUEST",
            &invite("REQUEST", 2, "120000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.kind, InvitationKind::Update);
    assert!(!card.actions.update);
    assert!(card.reason.unwrap().contains("server"));
    let rev = card.event.unwrap().revision.unwrap();
    assert_eq!(
        env.handle
            .update_from_invitation(id, rev, true)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    assert!(writes(&env).is_empty());
}

/// Someone else's daily meeting (23 to 27 Nov, 14:00 UTC) as the account
/// holds it; `client`: WeMailIt answers for it (`SCHEDULE-AGENT=CLIENT`).
fn series_copy(client: bool) -> Vec<u8> {
    let s = String::from_utf8(copy(0, "ACCEPTED")).unwrap().replace(
        "DTSTART:20261125T140000Z\r\nDTEND:20261125T150000Z\r\n",
        "DTSTART:20261123T140000Z\r\nDTEND:20261123T150000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\n",
    );
    if client {
        s.replace(
            "ORGANIZER;CN=Bo Boss:",
            "ORGANIZER;CN=Bo Boss;SCHEDULE-AGENT=CLIENT:",
        )
        .into_bytes()
    } else {
        s.into_bytes()
    }
}

/// An invitation (`method`, version `seq`) about one day of
/// [`series_copy`], 25 Nov, now starting at `start`.
fn day_invite(method: &str, seq: u32, start: &str) -> String {
    invite(method, seq, start).replace(
        "DTSTART:20261125T",
        "RECURRENCE-ID:20261125T140000Z\r\nDTSTART:20261125T",
    )
}

#[tokio::test]
async fn a_cancelled_day_is_left_out_of_the_series_only_on_request() {
    // Meetings D2: Remove This Day From My Calendar.
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &series_copy(true))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "dc@x",
            "CANCEL",
            &day_invite("CANCEL", 1, "140000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.occurrence);
    assert_eq!(card.kind, InvitationKind::Cancel);
    assert!(card.actions.remove && !card.actions.answer && !card.actions.update);
    assert!(writes(&env).is_empty(), "reading writes nothing");
    let rev = card.event.unwrap().revision.unwrap();
    let done = env
        .handle
        .remove_from_invitation(id, rev, true)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert_eq!(done.reply, ReplyStatus::NotSent);
    let w = writes(&env);
    assert_eq!(w.len(), 1, "one write, nothing deleted");
    assert_eq!(w[0].method, "PUT");
    assert!(w[0]
        .body
        .lines()
        .any(|l| l.starts_with("EXDATE") && l.contains("20261125T140000Z")));
    assert!(w[0].body.contains("RRULE:FREQ=DAILY;COUNT=5"));
    assert!(
        w[0].body.contains("SEQUENCE:0"),
        "the organizer's version is kept"
    );
    assert_eq!(
        on_server(&env, &c.work_path, "review.ics").unwrap(),
        w[0].body
    );
    // Now that day is not in the series: nothing more to do.
    let card = done.card.unwrap();
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("not in the series"));
}

#[tokio::test]
async fn a_changed_day_updates_that_day_only() {
    // Meetings D2: Update This Day In My Calendar.
    let env = env(DavState::default()).await;
    let c = cals(&env, &[("review.ics", &series_copy(true))]).await;
    let id = deliver(
        &env,
        &mail(
            "boss@example.org",
            "du@x",
            "REQUEST",
            &day_invite("REQUEST", 1, "150000"),
        ),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.occurrence);
    assert_eq!(card.kind, InvitationKind::Update);
    assert!(card.actions.update && !card.actions.answer && !card.actions.remove);
    let before = card.changes.clone().unwrap();
    assert!(before.time_changed);
    assert_eq!(before.start, 1_795_615_200, "25 Nov 14:00 UTC as it was");
    let rev = card.event.unwrap().revision.unwrap();
    let done = env
        .handle
        .update_from_invitation(id, rev, true)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert_eq!(done.reply, ReplyStatus::NotSent);
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    let body = &w[0].body;
    // The series as it was, and that one day as the organizer has it.
    assert!(body.contains("DTSTART:20261123T140000Z"));
    assert!(body.contains("RRULE:FREQ=DAILY;COUNT=5"));
    assert!(body.contains("RECURRENCE-ID:20261125T140000Z"));
    assert!(body.contains("DTSTART:20261125T150000Z"));
    assert_eq!(body.matches("SCHEDULE-AGENT=CLIENT").count(), 2);
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 2);
    assert!(!body.contains("METHOD:") && !body.contains("VTODO"));
    // The time changed: that day's answer is asked again; the series'
    // stays.
    assert!(body.contains(&format!("PARTSTAT=ACCEPTED:mailto:{ME}")));
    assert!(body.lines().any(|l| l.starts_with("ATTENDEE")
        && l.contains("PARTSTAT=NEEDS-ACTION")
        && l.ends_with(&format!("mailto:{ME}"))));
    assert!(on_server(&env, &c.work_path, "review.ics").is_some());
    // The same invitation again: current; answering one day waits (D1).
    let card = done.card.unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("one day"));
}

#[tokio::test]
async fn a_day_of_a_series_the_server_schedules_is_left_to_it() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &series_copy(false))]).await;
    for (n, (method, raw)) in [
        ("CANCEL", day_invite("CANCEL", 1, "140000")),
        ("REQUEST", day_invite("REQUEST", 1, "150000")),
    ]
    .into_iter()
    .enumerate()
    {
        let id = deliver(
            &env,
            &mail("boss@example.org", &format!("ds{n}@x"), method, &raw),
        )
        .await;
        env.dav.clear_log();
        let card = env
            .handle
            .message_invitation(id, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(card.actions, InvitationActions::default(), "{method}");
        assert!(card.reason.unwrap().contains("calendar server"));
        let rev = card.event.unwrap().revision.unwrap();
        for result in [
            env.handle
                .update_from_invitation(id, rev.clone(), true)
                .await
                .map(drop),
            env.handle
                .remove_from_invitation(id, rev.clone(), true)
                .await
                .map(drop),
        ] {
            assert_eq!(result.map_err(code), Err(ErrorCode::Refused));
        }
        assert!(writes(&env).is_empty());
    }
}

#[tokio::test]
async fn a_day_that_is_not_one_of_the_series_is_never_acted_on() {
    let env = env(DavState::default()).await;
    let _c = cals(&env, &[("review.ics", &series_copy(true))]).await;
    // 25 Nov at 09:00 is not a day of the series (14:00 daily).
    let raw = day_invite("CANCEL", 1, "140000").replace(
        "RECURRENCE-ID:20261125T140000Z",
        "RECURRENCE-ID:20261125T090000Z",
    );
    let id = deliver(&env, &mail("boss@example.org", "dn@x", "CANCEL", &raw)).await;
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("not in the series"));
}

/// [`invite`] addressed to a list, not to the account's address.
fn list_invite() -> String {
    invite("REQUEST", 0, "140000").replace(
        &format!("ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{ME}"),
        "ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:all-staff@example.org",
    )
}

#[tokio::test]
async fn an_invitation_not_for_your_address_is_added_without_answering() {
    // Meetings D3 and D4.
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let id = deliver(
        &env,
        &mail("boss@example.org", "l1@x", "REQUEST", &list_invite()),
    )
    .await;
    env.dav.clear_log();
    let card = env
        .handle
        .message_invitation(id, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!card.addressed_to_you);
    assert_eq!(
        card.you_answer_as.as_deref(),
        Some(ME),
        "only the account's"
    );
    assert!(card.actions.add_only && card.actions.answer);
    // Answering without the deliberate Answer As is refused, nothing
    // written or sent.
    assert_eq!(
        env.handle
            .answer_invitation(
                id,
                answer(PartStat::Accepted, Some(c.work), None),
                SendGate::unlimited()
            )
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::InvalidInput)
    );
    // Not a calendar of the owner's; a read-only one.
    assert_eq!(
        env.handle
            .add_invitation_to_calendar(id, DavCollectionId(999_999))
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        env.handle
            .add_invitation_to_calendar(id, c.team)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    assert!(writes(&env).is_empty());
    let done = env
        .handle
        .add_invitation_to_calendar(id, c.work)
        .await
        .unwrap();
    assert_eq!(done.outcome, InvitationOutcome::Saved);
    assert_eq!(done.reply, ReplyStatus::NotSent);
    assert!(done.added && done.event.is_some());
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].if_none_match.as_deref(), Some("*"));
    let body = &w[0].body;
    assert!(body.contains("UID:review-7"));
    assert!(!body.contains("ORGANIZER") && !body.contains("ATTENDEE"));
    assert!(!body.contains("METHOD:") && !body.contains("VTODO"));
    assert!(body.contains("Added from an invitation without answering it"));
    // Found again: the person's own copy, nothing more to do or send.
    let card = done.card.unwrap();
    assert_eq!(card.kind, InvitationKind::Current);
    assert_eq!(card.actions, InvitationActions::default());
    assert!(card.reason.unwrap().contains("own copy"));
    env.dav.clear_log();
    let mut as_self = answer(PartStat::Accepted, None, None);
    as_self.answer_as_self = true;
    assert_eq!(
        env.handle
            .answer_invitation(id, as_self, SendGate::unlimited())
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    assert_eq!(
        env.handle
            .add_invitation_to_calendar(id, c.work)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn answering_as_your_address_is_a_deliberate_choice() {
    // Meetings D3: Answer As, carried as `answer_as_self`.
    let env = env(DavState::default()).await;
    let c = cals(&env, &[]).await;
    let id = deliver(
        &env,
        &mail("boss@example.org", "l2@x", "REQUEST", &list_invite()),
    )
    .await;
    env.dav.clear_log();
    let mut as_self = answer(PartStat::Accepted, Some(c.work), None);
    as_self.answer_as_self = true;
    as_self.send_reply = false;
    let done = env
        .handle
        .answer_invitation(id, as_self, SendGate::unlimited())
        .await
        .unwrap();
    assert!(done.added);
    let w = writes(&env);
    assert_eq!(w.len(), 1);
    assert!(w[0]
        .body
        .contains(&format!("PARTSTAT=ACCEPTED:mailto:{ME}")));
    assert!(w[0].body.contains("all-staff@example.org"));
    // Addressed to the account: no Add To My Calendar Only.
    let mine = deliver(
        &env,
        &mail(
            "boss@example.org",
            "l3@x",
            "REQUEST",
            &invite("REQUEST", 0, "140000").replace("UID:review-7", "UID:review-8"),
        ),
    )
    .await;
    let card = env
        .handle
        .message_invitation(mine, None)
        .await
        .unwrap()
        .unwrap();
    assert!(card.addressed_to_you && card.you_answer_as.is_none());
    assert!(card.actions.answer && !card.actions.add_only);
    assert_eq!(
        env.handle
            .add_invitation_to_calendar(mine, c.work)
            .await
            .map(drop)
            .map_err(code),
        Err(ErrorCode::Refused)
    );
}
