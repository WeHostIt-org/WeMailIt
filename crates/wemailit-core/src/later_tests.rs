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
    let imap_config = FakeConfig::default();
    let password = imap_config.password.clone();
    let imap = FakeServer::start(imap_config).await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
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
            .run_scheduled_send(id, HostCheck::Allowed)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    f.due(id, 60).await;
    let run = f
        .engine
        .run_scheduled_send(id, HostCheck::Allowed)
        .await
        .unwrap();
    let ScheduledRun::Sent { item } = run else {
        panic!("not sent: {run:?}");
    };
    assert_eq!(item.state, ScheduleState::Sent);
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
            .run_scheduled_send(id, HostCheck::Allowed)
            .await
            .unwrap(),
        ScheduledRun::NotDue
    );
    assert!(f.engine.send_scheduled_now(id).await.is_err());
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
        f.engine.run_scheduled_send(id, HostCheck::Allowed),
        f.engine.run_scheduled_send(id, HostCheck::Allowed),
        f.engine.send_scheduled_now(id),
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
        .run_scheduled_send(id, HostCheck::Allowed)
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
        .run_scheduled_send(held, HostCheck::Hold(ScheduleProblem::Held))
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
        .run_scheduled_send(late, HostCheck::Allowed)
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
    let run = f.engine.send_scheduled_now(held).await.unwrap();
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
            .run_scheduled_send(paused, HostCheck::Allowed)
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
        .reschedule_send(paused, at, "UTC".into(), "everything".into())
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
        other.send_scheduled_now(id).await.map(drop),
        other
            .reschedule_send(id, now() + 3600, "UTC".into(), String::new())
            .await
            .map(drop),
        other.release_stale_send(id).await.map(drop),
    ] {
        assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
    }
    // The worker's run for another owner claims nothing.
    assert_eq!(
        other
            .run_scheduled_send(id, HostCheck::Allowed)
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
