//! Engine tests for Send Later and Snooze ([`crate::later`],
//! `engine/later.rs`), against the fake IMAP and SMTP servers. Above all: a
//! scheduled message goes out at most once and only as scheduled; nothing is
//! deleted.

use std::time::Duration;

use crate::compose::Draft;
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope};
use crate::error::{Error, ErrorCode};
use crate::imap::fake::{FakeConfig, FakeMessage, FakeServer, Spec};
use crate::imap::session::Connector;
use crate::later::{
    HostCheck, ScheduleProblem, ScheduleState, ScheduledRun, SnoozeState, SnoozedFolderChoice,
    WakeReason, SEND_AT_HEADER,
};
use crate::model::{Account, ActionSelection, EmailAddress, FolderId, FolderRole, Paging};
use crate::owner::OwnerId;
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;

const DRAFTS: &str = "Entw&APw-rfe";

struct Fixture {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    engine: Scope,
    account: Account,
}

async fn setup() -> Fixture {
    setup_smtp(FakeSmtpConfig::default()).await
}

async fn setup_smtp(smtp: FakeSmtpConfig) -> Fixture {
    let imap_config = FakeConfig::default();
    let password = imap_config.password.clone();
    let imap = FakeServer::start(imap_config).await;
    let smtp = FakeSmtpServer::start(smtp).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits::default(),
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", smtp.port, TransportSecurity::None);
    let account = engine
        .add_account(config, Secret::from(password.as_str()))
        .await
        .unwrap();
    engine.sync_account(account.id).await.unwrap();
    Fixture {
        imap,
        smtp,
        engine,
        account,
    }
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

fn draft(text: &str) -> Draft {
    Draft {
        to: vec![EmailAddress {
            name: None,
            address: "bob@example.org".into(),
        }],
        subject: "Plans".into(),
        text: text.into(),
        ..Draft::default()
    }
}

impl Fixture {
    fn messages(&self, mailbox: &str) -> Vec<FakeMessage> {
        self.imap.with(|s| {
            s.mailboxes
                .iter()
                .find(|m| m.name == mailbox)
                .map_or_else(Vec::new, |m| m.messages.clone())
        })
    }

    fn total(&self) -> usize {
        self.imap
            .with(|s| s.mailboxes.iter().map(|m| m.messages.len()).sum())
    }

    async fn schedule(&self, text: &str, at: i64) -> crate::engine::ScheduledSaved {
        self.engine
            .schedule_send(
                self.account.id,
                None,
                draft(text),
                at,
                "Europe/Amsterdam".into(),
                "everything".into(),
                false,
            )
            .await
            .unwrap()
    }

    /// Makes item `id` due `ago` seconds ago.
    async fn due(&self, id: i64, ago: i64) {
        let at = now() - ago;
        self.engine
            .db_for_tests()
            .call(move |s| s.later_times_for_tests(id, at, None))
            .await
            .unwrap();
    }

    async fn folder(&self, role: Option<FolderRole>, name: &str) -> FolderId {
        self.engine
            .list_folders(self.account.id)
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.role == role && (role.is_some() || f.name == name))
            .unwrap()
            .id
    }

    async fn wait_until(&self, mut done: impl FnMut(&Self) -> bool) {
        for _ in 0..100 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting");
    }
}

fn header_of(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or_default().to_owned();
    head.split("\r\n").find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
}

// ------------------------------------------------------------- Send Later

#[tokio::test]
async fn scheduling_saves_the_draft_with_its_time_and_lists_it() {
    let f = setup().await;
    let at = now() + 3600;
    let scheduled = f.schedule("Hello", at).await;
    assert_eq!(scheduled.item.state, ScheduleState::Waiting);
    assert_eq!(scheduled.item.send_at, at);
    assert_eq!(scheduled.item.time_zone, "Europe/Amsterdam");
    let copies = f.messages(DRAFTS);
    assert_eq!(copies.len(), 1);
    assert_eq!(
        header_of(&copies[0].raw, SEND_AT_HEADER),
        Some(at.to_string())
    );
    let list = f.engine.scheduled_sends().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].subject, "Plans");
    // Nothing was sent.
    assert_eq!(f.smtp.messages().len(), 0);
}

#[tokio::test]
async fn times_too_soon_or_too_far_and_no_recipient_are_refused() {
    let f = setup().await;
    for at in [now() + 30, now() + 400 * 24 * 3600] {
        let err = f
            .engine
            .schedule_send(
                f.account.id,
                None,
                draft("x"),
                at,
                "UTC".into(),
                String::new(),
                false,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::InvalidAction { field: "time", .. }),
            "{err:?}"
        );
    }
    let mut nobody = draft("x");
    nobody.to.clear();
    let err = f
        .engine
        .schedule_send(
            f.account.id,
            None,
            nobody,
            now() + 3600,
            "UTC".into(),
            String::new(),
            false,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidDraft { field: "to", .. }));
    assert_eq!(f.messages(DRAFTS).len(), 0);
}

#[tokio::test]
async fn a_due_message_is_sent_once_and_its_draft_leaves_after_the_sent_copy() {
    let f = setup().await;
    let s = f.schedule("Ship it", now() + 3600).await;
    let id = s.item.id;
    // Not due yet.
    assert_eq!(
        f.engine
            .run_scheduled_send(id, HostCheck::Allowed, None)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    f.due(id, 60).await;
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed, None)
        .await
        .unwrap();
    let ScheduledRun::Sent { item, recipients } = run else {
        panic!("not sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::Sent);
    assert_eq!(recipients, 1);
    assert_eq!(f.smtp.messages().len(), 1);
    let sent = &f.smtp.messages()[0];
    let data = String::from_utf8_lossy(&sent.data);
    assert!(data.contains("Ship it"));
    // The time and the draft marks are never in the message sent.
    assert!(!data.contains(SEND_AT_HEADER));
    assert!(!data.contains("X-WeMailIt-Draft-Id"));
    // The Sent copy is saved, then the draft leaves Drafts.
    f.wait_until(|f| !f.messages("Sent").is_empty() && f.messages(DRAFTS).is_empty())
        .await;
    // Again: nothing more.
    assert_eq!(
        f.engine
            .run_scheduled_send(id, HostCheck::Allowed, None)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    assert!(f.engine.send_scheduled_now(id, false, None).await.is_err());
    assert_eq!(f.smtp.messages().len(), 1);
    // Sent items leave the list.
    assert_eq!(f.engine.scheduled_sends().await.unwrap().len(), 0);
}

#[tokio::test]
async fn two_workers_at_once_send_it_once() {
    let f = setup().await;
    let s = f.schedule("Once", now() + 3600).await;
    let id = s.item.id;
    f.due(id, 30).await;
    let (first, second, third) = tokio::join!(
        f.engine.run_scheduled_send(id, HostCheck::Allowed, None),
        f.engine.run_scheduled_send(id, HostCheck::Allowed, None),
        f.engine.send_scheduled_now(id, false, None),
    );
    let sent = [first.ok(), second.ok(), third.ok()]
        .into_iter()
        .flatten()
        .filter(|r| matches!(r, ScheduledRun::Sent { .. }))
        .count();
    assert_eq!(sent, 1);
    assert_eq!(f.smtp.messages().len(), 1);
}

#[tokio::test]
async fn a_draft_changed_elsewhere_is_not_sent() {
    let f = setup().await;
    let s = f.schedule("First", now() + 3600).await;
    let id = s.item.id;
    // Another device saves the draft again (a new revision).
    let mut changed = draft("Changed");
    changed.saved_copy = Some(s.saved.message_id);
    f.engine
        .save_draft(f.account.id, Some(s.saved.draft_id.clone()), changed, false)
        .await
        .unwrap();
    f.due(id, 30).await;
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed, None)
        .await
        .unwrap();
    let ScheduledRun::NotSent { item } = run else {
        panic!("sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::NotSent);
    assert!(matches!(
        item.problem,
        Some(ScheduleProblem::ChangedElsewhere | ScheduleProblem::DraftGone)
    ));
    assert_eq!(f.smtp.messages().len(), 0);
    // The newer draft is kept.
    assert_eq!(f.messages(DRAFTS).len(), 1);
}

#[tokio::test]
async fn a_hold_or_a_late_first_try_never_sends() {
    let f = setup().await;
    let held = f.schedule("Held", now() + 3600).await.item.id;
    f.due(held, 30).await;
    let run = f
        .engine
        .run_scheduled_send(held, HostCheck::Hold(ScheduleProblem::Held), None)
        .await
        .unwrap();
    assert!(matches!(
        run,
        ScheduledRun::NotSent { ref item } if item.problem == Some(ScheduleProblem::Held)
    ));
    let late = f.schedule("Late", now() + 7200).await.item.id;
    f.due(late, 2 * 3600).await;
    let run = f
        .engine
        .run_scheduled_send(late, HostCheck::Allowed, None)
        .await
        .unwrap();
    assert!(matches!(
        run,
        ScheduledRun::NotSent { ref item } if item.problem == Some(ScheduleProblem::Late)
    ));
    assert_eq!(f.smtp.messages().len(), 0);
    // Both wait for the person, in the list.
    assert_eq!(f.engine.scheduled_sends().await.unwrap().len(), 2);
    // Send Now is the person's choice: it goes.
    let run = f
        .engine
        .send_scheduled_now(held, false, None)
        .await
        .unwrap();
    assert!(matches!(run, ScheduledRun::Sent { .. }), "{run:?}");
    assert_eq!(f.smtp.messages().len(), 1);
}

#[tokio::test]
async fn paused_and_kept_messages_are_not_sent_and_kept_drafts_stay() {
    let f = setup().await;
    let paused = f.schedule("Editing", now() + 3600).await.item.id;
    f.engine.pause_scheduled(paused).await.unwrap();
    f.due(paused, 30).await;
    assert_eq!(
        f.engine
            .run_scheduled_send(paused, HostCheck::Allowed, None)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    let kept = f.engine.keep_scheduled_as_draft(paused).await.unwrap();
    assert_eq!(kept.state, ScheduleState::Kept);
    assert_eq!(f.smtp.messages().len(), 0);
    // The draft is still in Drafts, without its time.
    let copies = f.messages(DRAFTS);
    assert_eq!(copies.len(), 1);
    assert_eq!(header_of(&copies[0].raw, SEND_AT_HEADER), None);
    assert_eq!(f.engine.scheduled_sends().await.unwrap().len(), 0);
    // Undo: back on the schedule, with its time in the copy again.
    let at = now() + 7200;
    let back = f
        .engine
        .reschedule_send(paused, at, "UTC".into(), "everything".into(), false)
        .await
        .unwrap();
    assert_eq!(back.state, ScheduleState::Waiting);
    assert_eq!(back.send_at, at);
    let copies = f.messages(DRAFTS);
    assert_eq!(copies.len(), 1);
    assert_eq!(
        header_of(&copies[0].raw, SEND_AT_HEADER),
        Some(at.to_string())
    );
}

/// Re-review E4: while a scheduled message is being sent, an ordinary send,
/// save or move (Discard) of its draft is refused: nothing goes out twice by
/// hand. Afterwards (not being sent) they work again.
#[tokio::test]
async fn a_draft_being_sent_from_scheduled_is_not_sent_saved_or_moved_by_hand() {
    let f = setup().await;
    let made = f.schedule("Going Out", now() + 3600).await;
    let id = made.item.id;
    f.due(id, 30).await;
    let owner = OwnerId::local();
    let t = now();
    f.engine
        .db_for_tests()
        .call(move |s| s.later_claim(&owner, id, &[ScheduleState::Waiting], Some(t), t))
        .await
        .unwrap()
        .expect("claimed");
    let draft_id = made.saved.draft_id.clone();
    let mut by_hand = draft("Going Out");
    by_hand.saved_draft_id = Some(draft_id.clone());
    let err = f
        .engine
        .send_message(f.account.id, by_hand.clone(), None)
        .await
        .unwrap_err();
    assert_eq!(err, Error::ScheduledSending);
    let err = f
        .engine
        .save_draft(f.account.id, Some(draft_id.clone()), draft("Changed"), true)
        .await
        .unwrap_err();
    assert_eq!(err, Error::ScheduledSending);
    let drafts = f.folder(Some(FolderRole::Drafts), "").await;
    let selection = ActionSelection {
        folder: drafts,
        messages: vec![made.saved.message_id],
        conversations: Vec::new(),
    };
    let err = f
        .engine
        .move_messages(selection, crate::model::MoveTarget::Trash)
        .await
        .unwrap_err();
    assert_eq!(err, Error::ScheduledSending);
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent by hand");
    assert_eq!(f.messages(DRAFTS).len(), 1, "the draft is where it was");
    // The claim ends (here: put back to waiting): a save is taken again.
    let old = now() - 3600;
    f.engine
        .db_for_tests()
        .call(move |s| s.later_times_for_tests(id, old, Some(old)))
        .await
        .unwrap();
    assert!(f.engine.release_stale_send(id).await.unwrap());
    f.engine
        .save_draft(f.account.id, Some(draft_id), draft("Changed"), true)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_stale_claim_returns_to_waiting_only_when_nothing_was_handed_over() {
    let f = setup().await;
    let id = f.schedule("Stale", now() + 3600).await.item.id;
    f.due(id, 30).await;
    // A sender claims it and stops before sending.
    let owner = OwnerId::local();
    let t = now();
    let claimed = f
        .engine
        .db_for_tests()
        .call(move |s| s.later_claim(&owner, id, &[ScheduleState::Waiting], Some(t), t))
        .await
        .unwrap();
    assert!(claimed.is_some());
    // A second claim gets nothing.
    let owner = OwnerId::local();
    let again = f
        .engine
        .db_for_tests()
        .call(move |s| s.later_claim(&owner, id, &[ScheduleState::Waiting], Some(t), t))
        .await
        .unwrap();
    assert!(again.is_none());
    // Not stale yet: nothing to release.
    assert_eq!(f.engine.stale_scheduled(now()).await.unwrap().len(), 0);
    let old = now() - 3600;
    f.engine
        .db_for_tests()
        .call(move |s| s.later_times_for_tests(id, old, Some(old)))
        .await
        .unwrap();
    assert_eq!(f.engine.stale_scheduled(now()).await.unwrap().len(), 1);
    assert!(f.engine.release_stale_send(id).await.unwrap());
    let item = &f.engine.scheduled_sends().await.unwrap()[0];
    assert_eq!(item.state, ScheduleState::Waiting);
    assert_eq!(f.smtp.messages().len(), 0);
}

#[tokio::test]
async fn another_owner_cannot_see_change_or_send_an_item() {
    let f = setup().await;
    let id = f.schedule("Mine", now() + 3600).await.item.id;
    f.due(id, 30).await;
    let other = f.engine.for_owner(OwnerId::new("mallory").unwrap());
    assert_eq!(other.scheduled_sends().await.unwrap().len(), 0);
    for result in [
        other.pause_scheduled(id).await.map(drop),
        other.keep_scheduled_as_draft(id).await.map(drop),
        other.send_scheduled_now(id, false, None).await.map(drop),
        other
            .reschedule_send(id, now() + 3600, "UTC".into(), String::new(), true)
            .await
            .map(drop),
        other.release_stale_send(id).await.map(drop),
    ] {
        assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
    }
    // The worker's run for another owner claims nothing.
    assert_eq!(
        other
            .run_scheduled_send(id, HostCheck::Allowed, None)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    assert_eq!(f.smtp.messages().len(), 0);
    assert_eq!(
        f.engine.scheduled_sends().await.unwrap()[0].state,
        ScheduleState::Waiting
    );
}

// ----------------------------------------------------------------- Snooze

async fn snooze_setup() -> (Fixture, FolderId) {
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("m1@example.org", "Lunch"));
    f.imap.add("INBOX", &Spec::new("m2@example.org", "Report"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder(Some(FolderRole::Inbox), "").await;
    (f, inbox)
}

async fn first_conversation(f: &Fixture, folder: FolderId) -> crate::model::ConversationId {
    f.engine
        .list_conversations(folder, Paging::first(50))
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|c| c.subject.as_deref() == Some("Lunch"))
        .unwrap()
        .id
}

#[tokio::test]
async fn snooze_needs_a_snoozed_folder_made_only_when_asked() {
    let (f, inbox) = snooze_setup().await;
    let state = f.engine.snoozed_folder(f.account.id).await.unwrap();
    assert_eq!(state.folder, None);
    let c = first_conversation(&f, inbox).await;
    let err = f
        .engine
        .snooze_messages(
            ActionSelection {
                folder: inbox,
                messages: Vec::new(),
                conversations: vec![c],
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidAction {
            field: "snoozed_folder",
            ..
        }
    ));
    // No folder was made by itself.
    assert!(f
        .imap
        .with(|s| !s.mailboxes.iter().any(|m| m.name == "Snoozed")));
    let made = f
        .engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    assert!(made.folder.is_some());
    assert!(f
        .imap
        .with(|s| s.mailboxes.iter().any(|m| m.name == "Snoozed")));
}

#[tokio::test]
async fn snoozed_mail_moves_away_and_comes_back_unread_with_nothing_deleted() {
    let (f, inbox) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    let total = f.total();
    let c = first_conversation(&f, inbox).await;
    let report = f
        .engine
        .snooze_messages(
            ActionSelection {
                folder: inbox,
                messages: Vec::new(),
                conversations: vec![c],
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap();
    assert_eq!(report.snoozed.len(), 1);
    assert_eq!(report.failed.len(), 0);
    assert_eq!(f.messages("Snoozed").len(), 1);
    assert_eq!(f.messages("INBOX").len(), 1);
    assert_eq!(f.total(), total);
    let item = &f.engine.snoozed_items().await.unwrap()[0];
    assert_eq!(item.state, SnoozeState::Snoozed);
    assert_eq!(item.origin_name, "INBOX");
    assert_eq!(item.subject, "Lunch");
    // Not due: nothing happens.
    assert!(f.engine.run_snooze_wake(item.id).await.unwrap().is_none());
    let id = item.id;
    let past = now() - 10;
    f.engine
        .db_for_tests()
        .call(move |s| s.snooze_time_for_tests(id, past))
        .await
        .unwrap();
    let woke = f.engine.run_snooze_wake(id).await.unwrap().unwrap();
    assert_eq!(woke.item.state, SnoozeState::Woken);
    assert_eq!(woke.item.woke_because, Some(WakeReason::Time));
    assert!(!woke.to_inbox_instead);
    assert_eq!(f.messages("Snoozed").len(), 0);
    let inbox_now = f.messages("INBOX");
    assert_eq!(inbox_now.len(), 2);
    assert!(inbox_now
        .iter()
        .all(|m| !m.flags.iter().any(|x| x == "\\Seen")));
    assert_eq!(f.total(), total);
    // Back From Snooze: listed as woken.
    let listed = f.engine.snoozed_items().await.unwrap();
    assert_eq!(listed[0].state, SnoozeState::Woken);
}

#[tokio::test]
async fn snooze_is_not_offered_in_sent() {
    let (f, _) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    f.imap.add("Sent", &Spec::new("s1@example.org", "Sent one"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let sent = f.folder(Some(FolderRole::Sent), "").await;
    let c = f
        .engine
        .list_conversations(sent, Paging::first(10))
        .await
        .unwrap()
        .items[0]
        .id;
    let err = f
        .engine
        .snooze_messages(
            ActionSelection {
                folder: sent,
                messages: Vec::new(),
                conversations: vec![c],
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidAction {
            field: "folder",
            ..
        }
    ));
}

#[tokio::test]
async fn a_new_reply_from_someone_else_wakes_it_early() {
    let (f, inbox) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    let c = first_conversation(&f, inbox).await;
    f.engine
        .snooze_messages(
            ActionSelection {
                folder: inbox,
                messages: Vec::new(),
                conversations: vec![c],
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap();
    // Nothing new yet.
    assert_eq!(f.engine.wake_for_replies().await.unwrap().len(), 0);
    let mut reply = Spec::new("r1@example.org", "Re: Lunch")
        .reply_to("m1@example.org", &["m1@example.org"])
        .date("Mon, 01 Jan 2035 10:00:00 +0000");
    reply.from = "carol@example.org".into();
    f.imap.add("INBOX", &reply);
    f.engine.sync_account(f.account.id).await.unwrap();
    let woken = f.engine.wake_for_replies().await.unwrap();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0].item.woke_because, Some(WakeReason::NewReply));
    assert_eq!(f.messages("Snoozed").len(), 0);
}

// ------------------------------------------------- Security review fixes

#[tokio::test]
async fn the_sending_limits_are_checked_with_every_recipient_of_the_copy() {
    let f = setup().await;
    let mut many = draft("Many");
    for n in 0..4 {
        many.cc.push(EmailAddress {
            name: None,
            address: format!("cc{n}@example.org"),
        });
    }
    let s = f
        .engine
        .schedule_send(
            f.account.id,
            None,
            many,
            now() + 3600,
            "UTC".into(),
            "everything".into(),
            false,
        )
        .await
        .unwrap();
    let id = s.item.id;
    f.due(id, 30).await;
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let refuse: crate::later::SendBudget = std::sync::Arc::new(move |n| {
        seen.lock().unwrap().push(n);
        false
    });
    // Over the limit at its time: not sent, tried again later (D14).
    let run = f
        .engine
        .run_scheduled_send(
            id,
            HostCheck::Allowed,
            Some(crate::later::SendChecks::budget(refuse.clone())),
        )
        .await
        .unwrap();
    let ScheduledRun::NotSent { item } = run else {
        panic!("sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::Waiting);
    assert_eq!(item.problem, Some(ScheduleProblem::Limits));
    assert_eq!(*asked.lock().unwrap(), vec![5]);
    // Send Now over the limit: Not Sent, Limits.
    let run = f
        .engine
        .send_scheduled_now(id, false, Some(refuse))
        .await
        .unwrap();
    assert!(matches!(
        run,
        ScheduledRun::NotSent { ref item } if item.problem == Some(ScheduleProblem::Limits)
    ));
    assert_eq!(f.smtp.messages().len(), 0);
    // Within the limit: sent, and the host is told all five.
    let allow: crate::later::SendBudget = std::sync::Arc::new(|n| n <= 5);
    let run = f
        .engine
        .send_scheduled_now(id, false, Some(allow))
        .await
        .unwrap();
    assert!(
        matches!(run, ScheduledRun::Sent { recipients: 5, .. }),
        "{run:?}"
    );
}

#[tokio::test]
async fn the_sender_is_always_the_accounts_own_address() {
    let f = setup().await;
    let mut other = draft("From someone else");
    other.from = Some(EmailAddress {
        name: Some("Ada".into()),
        address: "mallory@example.net".into(),
    });
    let s = f
        .engine
        .schedule_send(
            f.account.id,
            None,
            other,
            now() + 3600,
            "UTC".into(),
            "everything".into(),
            false,
        )
        .await
        .unwrap();
    f.due(s.item.id, 30).await;
    let run = f
        .engine
        .run_scheduled_send(s.item.id, HostCheck::Allowed, None)
        .await
        .unwrap();
    assert!(matches!(run, ScheduledRun::Sent { .. }), "{run:?}");
    let sent = &f.smtp.messages()[0];
    let data = String::from_utf8_lossy(&sent.data);
    let from = header_of(&sent.data, "From").unwrap();
    assert!(from.contains("ada@example.org"), "{from}");
    assert!(!data.contains("mallory@example.net"));
}

#[tokio::test]
async fn may_have_been_sent_goes_again_only_when_confirmed() {
    let f = setup().await;
    let id = f.schedule("Maybe", now() + 3600).await.item.id;
    f.engine
        .db_for_tests()
        .call(move |s| s.later_state_for_tests(id, ScheduleState::MaybeSent))
        .await
        .unwrap();
    let field = |e: Error| {
        matches!(
            e,
            Error::InvalidAction {
                field: "may_send_twice",
                ..
            }
        )
    };
    assert!(field(
        f.engine
            .send_scheduled_now(id, false, None)
            .await
            .unwrap_err()
    ));
    assert!(field(
        f.engine
            .reschedule_send(id, now() + 7200, "UTC".into(), String::new(), false)
            .await
            .unwrap_err()
    ));
    assert_eq!(f.smtp.messages().len(), 0);
    assert_eq!(
        f.engine.scheduled_sends().await.unwrap()[0].state,
        ScheduleState::MaybeSent
    );
    // Confirmed: it goes (with a new key).
    let run = f.engine.send_scheduled_now(id, true, None).await.unwrap();
    assert!(matches!(run, ScheduledRun::Sent { .. }), "{run:?}");
    assert_eq!(f.smtp.messages().len(), 1);
}

#[tokio::test]
async fn a_stale_claim_handed_over_is_may_have_been_sent_without_a_key_record() {
    let f = setup().await;
    let id = f.schedule("Handed", now() + 3600).await.item.id;
    f.due(id, 30).await;
    let owner = OwnerId::local();
    let t = now();
    let claimed = f
        .engine
        .db_for_tests()
        .call(move |s| s.later_claim(&owner, id, &[ScheduleState::Waiting], Some(t), t))
        .await
        .unwrap()
        .unwrap();
    // The sender recorded the hand-over, then stopped; no key record is
    // left (as after its 24 hours).
    let owner = OwnerId::local();
    let claim = claimed.claim.clone().unwrap();
    f.engine
        .db_for_tests()
        .call(move |s| s.later_handed(&owner, id, &claim, t))
        .await
        .unwrap();
    let old = now() - 3 * 24 * 3600;
    f.engine
        .db_for_tests()
        .call(move |s| s.later_times_for_tests(id, old, Some(old)))
        .await
        .unwrap();
    assert!(f.engine.release_stale_send(id).await.unwrap());
    let item = &f.engine.scheduled_sends().await.unwrap()[0];
    assert_eq!(item.state, ScheduleState::MaybeSent);
    // Never sent again by itself, nor by Send Now without the confirmation.
    assert!(f.engine.send_scheduled_now(id, false, None).await.is_err());
    assert_eq!(f.smtp.messages().len(), 0);
}

#[tokio::test]
async fn held_for_your_check_never_sends_by_itself_and_resumes_when_asked() {
    let f = setup().await;
    let a = f.schedule("A", now() + 3600).await.item.id;
    let b = f.schedule("B", now() + 3600).await.item.id;
    let c = f.schedule("C", now() + 3600).await.item.id;
    assert_eq!(f.engine.hold_scheduled_for_check().await.unwrap(), 3);
    for id in [a, b, c] {
        f.due(id, 30).await;
        assert_eq!(
            f.engine
                .run_scheduled_send(id, HostCheck::Allowed, None)
                .await
                .unwrap(),
            ScheduledRun::NotDue
        );
    }
    let list = f.engine.scheduled_sends().await.unwrap();
    assert!(list.iter().all(|i| i.state == ScheduleState::Held
        && i.problem == Some(ScheduleProblem::CredentialsChanged)));
    assert_eq!(f.smtp.messages().len(), 0);
    // A held one is the person's: Send Now sends it.
    let run = f.engine.send_scheduled_now(a, false, None).await.unwrap();
    assert!(matches!(run, ScheduledRun::Sent { .. }), "{run:?}");
    // Keep As Draft keeps another.
    let kept = f.engine.keep_scheduled_as_draft(b).await.unwrap();
    assert_eq!(kept.state, ScheduleState::Kept);
    // Resume All puts the rest back, with the new scope.
    let resumed = f
        .engine
        .resume_held_scheduled("everything#new".into())
        .await
        .unwrap();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].id, c);
    assert_eq!(resumed[0].state, ScheduleState::Waiting);
    // A mark that no longer matches at its time holds it again.
    let run = f
        .engine
        .run_scheduled_send(
            c,
            HostCheck::Hold(ScheduleProblem::CredentialsChanged),
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        run,
        ScheduledRun::NotSent { ref item } if item.state == ScheduleState::Held
    ));
    assert_eq!(f.smtp.messages().len(), 1);
}

#[tokio::test]
async fn not_sent_items_count_against_the_limit() {
    let f = setup().await;
    let id = f.schedule("Counted", now() + 3600).await.item.id;
    f.engine
        .db_for_tests()
        .call(move |s| s.later_state_for_tests(id, ScheduleState::NotSent))
        .await
        .unwrap();
    let list = f.engine.scheduled_sends().await.unwrap();
    assert_eq!(list.iter().filter(|i| i.state.counts()).count(), 1);
}

async fn snooze_lunch(f: &Fixture, inbox: FolderId) -> crate::later::SnoozeReport {
    let c = first_conversation(f, inbox).await;
    f.engine
        .snooze_messages(
            ActionSelection {
                folder: inbox,
                messages: Vec::new(),
                conversations: vec![c],
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap()
}

async fn make_due(f: &Fixture, id: i64) {
    let past = now() - 10;
    f.engine
        .db_for_tests()
        .call(move |s| s.snooze_time_for_tests(id, past))
        .await
        .unwrap();
}

#[tokio::test]
async fn snoozing_over_the_limit_moves_nothing() {
    let (f, inbox) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    // 999 open snoozes already (recorded directly).
    let owner = OwnerId::local();
    let write = crate::store::later::SnoozeWrite {
        account: f.account.id,
        origin_path: "INBOX".into(),
        snoozed_path: "Snoozed".into(),
        wake_at: now() + 3600,
        time_zone: "UTC".into(),
        host_scope: String::new(),
    };
    let groups: Vec<Vec<String>> = (0..999)
        .map(|n| vec![format!("<x{n}@example.org>")])
        .collect();
    let t = now();
    f.engine
        .db_for_tests()
        .call(move |s| s.snooze_insert_many(&owner, &write, &groups, t))
        .await
        .unwrap()
        .unwrap();
    // Two conversations would make 1001: refused, and nothing moved.
    let all: Vec<_> = f
        .engine
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(all.len(), 2);
    let err = f
        .engine
        .snooze_messages(
            ActionSelection {
                folder: inbox,
                messages: Vec::new(),
                conversations: all,
            },
            now() + 3600,
            "UTC".into(),
            String::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::TooMany(_)), "{err:?}");
    assert_eq!(f.messages("Snoozed").len(), 0);
    assert_eq!(f.messages("INBOX").len(), 2);
}

#[tokio::test]
async fn a_snooze_wakes_from_its_own_folder_after_the_snoozed_folder_changes() {
    let (f, inbox) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    let id = snooze_lunch(&f, inbox).await.snoozed[0].id;
    // Another Snoozed folder is chosen afterwards.
    f.imap.add_mailbox("Later", None);
    f.engine.sync_account(f.account.id).await.unwrap();
    let later = f.folder(None, "Later").await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Choose(later))
        .await
        .unwrap();
    // Still listed with its mail, and woken from "Snoozed".
    let item = &f.engine.snoozed_items().await.unwrap()[0];
    assert_eq!(item.messages.len(), 1);
    assert!(!item.folder_missing);
    make_due(&f, id).await;
    let woke = f.engine.run_snooze_wake(id).await.unwrap().unwrap();
    assert_eq!(woke.item.state, SnoozeState::Woken);
    assert_eq!(f.messages("Snoozed").len(), 0);
    assert_eq!(f.messages("INBOX").len(), 2);
}

#[tokio::test]
async fn a_snooze_whose_folder_is_gone_stays_snoozed_and_says_so() {
    let (f, inbox) = snooze_setup().await;
    f.engine
        .set_snoozed_folder(f.account.id, SnoozedFolderChoice::Create)
        .await
        .unwrap();
    let id = snooze_lunch(&f, inbox).await.snoozed[0].id;
    // The Snoozed folder is renamed on the mail server.
    f.imap.with(|s| {
        if let Some(m) = s.mailboxes.iter_mut().find(|m| m.name == "Snoozed") {
            m.name = "Snoozed Old".into();
        }
    });
    f.engine.sync_account(f.account.id).await.unwrap();
    make_due(&f, id).await;
    assert!(f.engine.run_snooze_wake(id).await.is_err());
    let item = f
        .engine
        .snoozed_items()
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.id == id)
        .unwrap();
    assert_eq!(item.state, SnoozeState::Snoozed);
    assert!(item.folder_missing);
    // Nothing was deleted.
    assert_eq!(f.messages("Snoozed Old").len(), 1);
}

/// The host's last check before the hand-off, answering `ok`.
fn hand_off(ok: bool) -> crate::later::SendChecks {
    crate::later::SendChecks {
        budget: std::sync::Arc::new(|_| true),
        hand_off: Some(std::sync::Arc::new(move || Box::pin(async move { ok }))),
    }
}

// Re-review N1: an event between the claim and the hand-off holds that one
// message For Your Check; nothing is sent, and never by itself.
#[tokio::test]
async fn a_change_between_the_claim_and_the_hand_off_holds_it() {
    let f = setup().await;
    let id = f.schedule("Late change", now() + 3600).await.item.id;
    f.due(id, 30).await;
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed, Some(hand_off(false)))
        .await
        .unwrap();
    let ScheduledRun::NotSent { item } = run else {
        panic!("sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::Held);
    assert_eq!(item.problem, Some(ScheduleProblem::CredentialsChanged));
    assert_eq!(f.smtp.messages().len(), 0);
    assert!(matches!(
        f.engine
            .run_scheduled_send(id, HostCheck::Allowed, Some(hand_off(true)))
            .await
            .unwrap(),
        ScheduledRun::NotDue
    ));
    assert_eq!(f.smtp.messages().len(), 0);
}

// Re-review: the send's time limit firing before anything was handed over
// is a temporary failure, tried again later; nothing was sent.
#[tokio::test]
async fn the_time_limit_before_the_hand_off_tries_again_later() {
    crate::later::SEND_LIMIT_FOR_TESTS.with(|c| c.set(Some(Duration::from_secs(2))));
    let f = setup().await;
    let id = f.schedule("Slow", now() + 3600).await.item.id;
    f.due(id, 30).await;
    let stall = crate::later::SendChecks {
        budget: std::sync::Arc::new(|_| true),
        hand_off: Some(std::sync::Arc::new(|| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                true
            })
        })),
    };
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed, Some(stall))
        .await
        .unwrap();
    let ScheduledRun::NotSent { item } = run else {
        panic!("sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::Waiting);
    assert!(item.next_try_at > now());
    assert_eq!(f.smtp.messages().len(), 0);
}

// Re-review: the send's time limit firing after the hand-off began is May
// Have Been Sent, never sent again by itself.
#[tokio::test]
async fn the_time_limit_after_the_hand_off_is_may_have_been_sent() {
    crate::later::SEND_LIMIT_FOR_TESTS.with(|c| c.set(Some(Duration::from_secs(8))));
    let hold = crate::imap::fake::Hold::new("DATA");
    let f = setup_smtp(FakeSmtpConfig {
        hold_after_data: Some(hold.clone()),
        ..FakeSmtpConfig::default()
    })
    .await;
    let id = f.schedule("Stalled", now() + 3600).await.item.id;
    f.due(id, 30).await;
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed, None)
        .await
        .unwrap();
    let ScheduledRun::NotSent { item } = run else {
        panic!("sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::MaybeSent);
    assert_eq!(f.smtp.messages().len(), 1);
    assert!(matches!(
        f.engine
            .run_scheduled_send(id, HostCheck::Allowed, None)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    ));
    hold.release.notify_waiters();
    assert_eq!(f.smtp.messages().len(), 1);
}
