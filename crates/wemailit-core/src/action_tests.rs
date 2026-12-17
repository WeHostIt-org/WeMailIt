//! Mail action tests (flags, move, archive, trash, junk) against the fake IMAP
//! server, with and without `MOVE`, `UIDPLUS`, `CONDSTORE` and `QRESYNC`.

/// Tags (keywords) on mail, with this file's fixture.
#[path = "tag_tests.rs"]
mod tag_tests;

use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope};
use crate::error::{Error, ErrorCode, MailError};
use crate::imap::fake::{FakeConfig, FakeServer, Hold, PermanentFlags, Spec};
use crate::imap::session::Connector;
use crate::model::{
    Account, ActionOutcome, ActionReport, ActionSelection, ConversationId, FlagChange, Folder,
    FolderId, FolderRole, MessageId, MessageSummary, MoveTarget, Paging, SearchQuery,
};
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::tls::TlsSource;

struct Fixture {
    server: FakeServer,
    engine: Scope,
    account: Account,
}

async fn setup_with(
    config: FakeConfig,
    limits: EngineLimits,
    prepare: impl FnOnce(&FakeServer),
) -> Fixture {
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    prepare(&server);
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        limits,
    );
    let mut account_config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
    account_config.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
    let account = engine
        .add_account(account_config, Secret::from(password.as_str()))
        .await
        .unwrap();
    Fixture {
        server,
        engine,
        account,
    }
}

/// A server with Archive (`\Archive`) and Junk (`\Junk`) folders and a thread of
/// two messages in INBOX whose reply also sits in Sent, plus one more message.
async fn setup(config: FakeConfig) -> Fixture {
    let f = setup_with(config, EngineLimits::default(), |s| {
        s.add_mailbox("Archiv", Some("\\Archive"));
        s.add_mailbox("Spam", Some("\\Junk"));
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    f
}

fn seed(server: &FakeServer) {
    server.add(
        "INBOX",
        &Spec::new("a@example.org", "Plan").date("Mon, 03 Jun 2024 09:00:00 +0000"),
    );
    server.add(
        "INBOX",
        &Spec::new("c@example.org", "Re: Plan")
            .reply_to("b@example.org", &["a@example.org", "b@example.org"])
            .date("Mon, 03 Jun 2024 11:00:00 +0000"),
    );
    server.add(
        "INBOX",
        &Spec::new("d@example.org", "Lunch")
            .seen()
            .date("Sun, 02 Jun 2024 08:00:00 +0000"),
    );
    server.add(
        "Sent",
        &Spec::new("b@example.org", "Re: Plan")
            .reply_to("a@example.org", &["a@example.org"])
            .date("Mon, 03 Jun 2024 10:00:00 +0000"),
    );
}

/// Local state of one folder: counts and `(uid, seen, flagged, subject)`.
type FolderState = (String, u32, u32, Vec<(u32, bool, bool, String)>);

impl Fixture {
    async fn folders(&self) -> Vec<Folder> {
        self.engine.list_folders(self.account.id).await.unwrap()
    }

    async fn folder(&self, name: &str) -> Folder {
        let folders = self.folders().await;
        let names: Vec<String> = folders.iter().map(|f| f.name.clone()).collect();
        folders
            .into_iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no folder {name} in {names:?}"))
    }

    async fn messages(&self, name: &str) -> Vec<MessageSummary> {
        let folder = self.folder(name).await;
        let page = self
            .engine
            .list_conversations(folder.id, Paging::first(100))
            .await
            .unwrap();
        let mut out = Vec::new();
        for c in page.items {
            let conversation = self.engine.conversation(c.id).await.unwrap();
            out.extend(
                conversation
                    .messages
                    .into_iter()
                    .filter(|m| m.folder_id == folder.id),
            );
        }
        out.sort_by_key(|m| m.uid);
        out
    }

    async fn message(&self, folder: &str, subject: &str) -> MessageSummary {
        self.messages(folder)
            .await
            .into_iter()
            .find(|m| m.subject.as_deref() == Some(subject))
            .unwrap_or_else(|| panic!("no {subject} in {folder}"))
    }

    async fn conversation_of(&self, folder: &str, subject: &str) -> ConversationId {
        self.message(folder, subject).await.conversation_id
    }

    async fn state(&self) -> Vec<FolderState> {
        let mut out = Vec::new();
        for folder in self.folders().await {
            if !folder.selectable {
                continue;
            }
            let messages = self
                .messages(&folder.name)
                .await
                .into_iter()
                .map(|m| {
                    (
                        m.uid,
                        m.flags.seen,
                        m.flags.flagged,
                        m.subject.unwrap_or_default(),
                    )
                })
                .collect();
            out.push((
                folder.name,
                folder.total_count,
                folder.unread_count,
                messages,
            ));
        }
        out
    }

    /// The local store matches the server: same UIDs and the same `\Seen` and
    /// `\Flagged` in every folder.
    async fn assert_matches_server(&self) {
        for folder in self.folders().await {
            if !folder.selectable {
                continue;
            }
            let path = self.server.with(|s| {
                s.mailboxes
                    .iter()
                    .find(|m| crate::imap::utf7::decode(&m.name) == folder.name)
                    .map(|m| m.name.clone())
            });
            let Some(path) = path else { continue };
            let local = self.messages(&folder.name).await;
            let local_uids: Vec<u32> = local.iter().map(|m| m.uid).collect();
            assert_eq!(
                local_uids,
                self.server.uids(&path),
                "UIDs of {}",
                folder.name
            );
            for m in &local {
                let flags = self.server.flags(&path, m.uid).unwrap();
                let has = |f: &str| flags.iter().any(|x| x.eq_ignore_ascii_case(f));
                assert_eq!(
                    m.flags.seen,
                    has("\\Seen"),
                    "seen of {} {}",
                    folder.name,
                    m.uid
                );
                assert_eq!(
                    m.flags.flagged,
                    has("\\Flagged"),
                    "flagged of {} {}",
                    folder.name,
                    m.uid
                );
            }
        }
    }

    /// Syncs, and checks the sync found nothing new to store and changed nothing.
    async fn assert_no_drift(&self) {
        let before = self.state().await;
        let report = self.engine.sync_account(self.account.id).await.unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let new: u32 = report.folders.iter().map(|r| r.new_messages).sum();
        assert_eq!(new, 0, "the sync stored messages the action had stored");
        assert_eq!(
            self.state().await,
            before,
            "the sync changed what the action stored"
        );
        self.assert_matches_server().await;
    }

    fn commands(&self) -> Vec<String> {
        self.server.with(|s| s.commands.clone())
    }

    fn clear_commands(&self) {
        self.server.with(|s| s.commands.clear());
    }
}

fn messages(folder: FolderId, ids: &[MessageId]) -> ActionSelection {
    ActionSelection {
        folder,
        messages: ids.to_vec(),
        conversations: Vec::new(),
    }
}

fn conversations(folder: FolderId, ids: &[ConversationId]) -> ActionSelection {
    ActionSelection {
        folder,
        messages: Vec::new(),
        conversations: ids.to_vec(),
    }
}

fn seen(value: bool) -> FlagChange {
    FlagChange {
        seen: Some(value),
        flagged: None,
    }
}

fn flagged(value: bool) -> FlagChange {
    FlagChange {
        seen: None,
        flagged: Some(value),
    }
}

fn outcomes(report: &ActionReport) -> Vec<ActionOutcome> {
    report.results.iter().map(|r| r.outcome).collect()
}

fn client(err: &Error) -> MailError {
    MailError::from_internal(err, false)
}

/// Verbs of the commands that change mailboxes.
fn changing(commands: &[String]) -> Vec<String> {
    commands
        .iter()
        .filter(|c| {
            [
                "UID STORE",
                "UID MOVE",
                "UID COPY",
                "UID EXPUNGE",
                "EXPUNGE",
                "APPEND",
            ]
            .iter()
            .any(|v| c.starts_with(v))
        })
        .cloned()
        .collect()
}

fn configs() -> Vec<(String, FakeConfig)> {
    let mut out = Vec::new();
    for move_ext in [true, false] {
        for uidplus in [true, false] {
            for (condstore, qresync) in [(false, false), (true, false), (true, true)] {
                out.push((
                    format!(
                        "move={move_ext} uidplus={uidplus} condstore={condstore} qresync={qresync}"
                    ),
                    FakeConfig {
                        condstore,
                        qresync,
                        move_ext,
                        uidplus,
                        ..FakeConfig::default()
                    },
                ));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ flags

#[tokio::test]
async fn flags_change_on_the_server_then_locally_for_every_server_kind() {
    for (name, config) in configs() {
        let f = setup(config).await;
        let inbox = f.folder("INBOX").await;
        assert_eq!(inbox.unread_count, 2, "{name}");
        let plan = f.message("INBOX", "Plan").await;

        let report = f
            .engine
            .set_flags(messages(inbox.id, &[plan.id]), seen(true))
            .await
            .unwrap();
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        // What it was before, for Undo.
        assert_eq!(
            report.results[0].before,
            Some(crate::FlagState {
                seen: plan.flags.seen,
                flagged: plan.flags.flagged,
                keyword: None,
            }),
            "{name}"
        );
        assert!(!plan.flags.seen, "{name}");
        assert!(f.message("INBOX", "Plan").await.flags.seen, "{name}");
        assert_eq!(f.folder("INBOX").await.unread_count, 1, "{name}");

        let report = f
            .engine
            .set_flags(messages(inbox.id, &[plan.id]), flagged(true))
            .await
            .unwrap();
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        assert_eq!(
            report.results[0].before.map(|b| b.seen),
            Some(true),
            "{name}"
        );
        let plan = f.message("INBOX", "Plan").await;
        assert!(plan.flags.flagged && plan.flags.seen, "{name}");

        f.engine
            .set_flags(
                messages(inbox.id, &[plan.id]),
                FlagChange {
                    seen: Some(false),
                    flagged: Some(false),
                },
            )
            .await
            .unwrap();
        let plan = f.message("INBOX", "Plan").await;
        assert!(!plan.flags.flagged && !plan.flags.seen, "{name}");
        f.assert_matches_server().await;
        f.assert_no_drift().await;
        // Only the flags were ever changed: no message left any folder.
        assert!(
            changing(&f.commands())
                .iter()
                .all(|c| c.starts_with("UID STORE")),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_earlier_state_is_the_servers_not_a_stale_local_copy() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    assert!(!plan.flags.flagged && !plan.flags.seen);
    // Flagged and read in another program; WeMailIt has not synced since.
    f.server
        .set_flags("INBOX", plan.uid, &["\\Flagged", "\\Seen"]);
    assert!(!f.message("INBOX", "Plan").await.flags.flagged);
    f.clear_commands();

    let report = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id]), flagged(true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    // Undo must not remove the other program's flag, so the earlier state is
    // what the server had, not what the local copy showed.
    assert_eq!(
        report.results[0].before,
        Some(crate::FlagState {
            seen: true,
            flagged: true,
            keyword: None,
        })
    );
    // Read in the same session, right before the change.
    let commands = f.commands();
    let fetch = commands
        .iter()
        .position(|c| c.starts_with("UID FETCH") && c.contains("FLAGS"))
        .expect("a FETCH of the flags");
    let store = commands
        .iter()
        .position(|c| c.starts_with("UID STORE"))
        .expect("the STORE");
    assert!(fetch < store, "{commands:?}");
}

#[tokio::test]
async fn a_message_the_server_sends_no_flags_for_has_no_earlier_state() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    // Gone on the server before the change: no flags come back, so nothing is
    // claimed about what it was.
    f.server.expunge("INBOX", plan.uid);
    let report = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Gone]);
    assert_eq!(report.results[0].before, None);
}

#[tokio::test]
async fn a_conversation_changes_only_in_the_folder_it_is_acted_on_from() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let thread = f.conversation_of("INBOX", "Plan").await;
    // The reply in Sent belongs to the same conversation.
    let sent_reply = f.message("Sent", "Re: Plan").await;
    assert_eq!(sent_reply.conversation_id, thread);

    let report = f
        .engine
        .set_flags(conversations(inbox.id, &[thread]), flagged(true))
        .await
        .unwrap();
    assert_eq!(report.results.len(), 2, "only the two Inbox messages");
    assert!(!f.message("Sent", "Re: Plan").await.flags.flagged);
    let sent_path_flags = f.server.flags("Sent", sent_reply.uid).unwrap();
    assert!(!sent_path_flags.iter().any(|x| x == "\\Flagged"));

    // Moving the conversation to Trash leaves its Sent copy alone too.
    let report = f
        .engine
        .move_to_trash(conversations(inbox.id, &[thread]))
        .await
        .unwrap();
    assert_eq!(report.results.len(), 2);
    assert_eq!(f.server.uids("Sent"), vec![sent_reply.uid]);
    assert_eq!(f.messages("Sent").await.len(), 1);
    f.assert_no_drift().await;

    // A message of the conversation that is not in the folder is not found.
    let err = f
        .engine
        .set_flags(messages(inbox.id, &[sent_reply.id]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::NotFound);
    // Nor is a conversation with no message in the folder.
    let archive = f.folder("Archiv").await;
    let err = f
        .engine
        .set_flags(conversations(archive.id, &[thread]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_concurrent_flag_change_by_another_client_is_kept() {
    for (name, config) in configs()
        .into_iter()
        .filter(|(_, c)| c.move_ext && c.uidplus)
    {
        let f = setup(config).await;
        let inbox = f.folder("INBOX").await;
        let plan = f.message("INBOX", "Plan").await;
        let hold = Hold::new("UID STORE");
        f.server.with(|s| s.hold = Some(hold.clone()));
        let engine = f.engine.clone();
        let task = tokio::spawn(async move {
            engine
                .set_flags(messages(inbox.id, &[plan.id]), seen(true))
                .await
        });
        hold.reached.notified().await;
        // Another client flags the message while our store waits.
        f.server
            .set_flags("INBOX", plan.uid, &["\\Flagged", "$Forwarded"]);
        hold.release.notify_one();
        let report = task.await.unwrap().unwrap();
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        let after = f.message("INBOX", "Plan").await;
        assert!(after.flags.seen && after.flags.flagged, "{name}: {after:?}");
        assert_eq!(
            after.flags.keywords,
            vec!["$Forwarded".to_owned()],
            "{name}"
        );
        let server_flags = f.server.flags("INBOX", plan.uid).unwrap();
        assert!(server_flags.contains(&"\\Flagged".to_owned()), "{name}");
        f.assert_no_drift().await;
    }
}

#[tokio::test]
async fn a_message_deleted_elsewhere_is_reported_gone() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let lunch = f.message("INBOX", "Lunch").await;
    f.server.expunge("INBOX", plan.uid);

    let report = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id, lunch.id]), flagged(true))
        .await
        .unwrap();
    let by_id = |id| {
        report
            .results
            .iter()
            .find(|r| r.message == id)
            .unwrap()
            .outcome
    };
    assert_eq!(by_id(plan.id), ActionOutcome::Gone);
    assert_eq!(by_id(lunch.id), ActionOutcome::Done);
    assert!(f.messages("INBOX").await.iter().all(|m| m.id != plan.id));
    f.assert_no_drift().await;

    // Moving a message another client removed: gone, nothing stored in Trash.
    let reply = f.message("INBOX", "Re: Plan").await;
    f.server.expunge("INBOX", reply.uid);
    let report = f
        .engine
        .move_to_trash(messages(inbox.id, &[reply.id, lunch.id]))
        .await
        .unwrap();
    let by_id = |id| {
        report
            .results
            .iter()
            .find(|r| r.message == id)
            .unwrap()
            .outcome
    };
    assert_eq!(by_id(reply.id), ActionOutcome::Gone);
    assert_eq!(by_id(lunch.id), ActionOutcome::Done);
    assert_eq!(f.messages("Trash").await.len(), 1);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn mark_read_on_open_marks_only_unread_messages_in_the_folder() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let thread = f.conversation_of("INBOX", "Plan").await;
    let report = f.engine.mark_read_on_open(inbox.id, thread).await.unwrap();
    assert_eq!(report.results.len(), 2);
    assert_eq!(f.folder("INBOX").await.unread_count, 0);
    f.assert_matches_server().await;

    // Nothing unread: no connection at all.
    let logins = f.server.with(|s| s.logins);
    let report = f.engine.mark_read_on_open(inbox.id, thread).await.unwrap();
    assert_eq!(report.results.len(), 0, "{report:?}");
    assert_eq!(f.server.with(|s| s.logins), logins);
    f.assert_no_drift().await;
}

// ------------------------------------------------------------------ moves

#[tokio::test]
async fn moves_work_for_every_server_kind_and_never_expunge_everything() {
    for (name, config) in configs() {
        let safe = config.move_ext || config.uidplus;
        let f = setup(config).await;
        let inbox = f.folder("INBOX").await;
        let lunch = f.message("INBOX", "Lunch").await;
        // Another client's message marked \Deleted must survive our move.
        f.server
            .set_flags("INBOX", lunch.uid, &["\\Seen", "\\Deleted"]);
        f.engine.sync_account(f.account.id).await.unwrap();
        let plan = f.message("INBOX", "Plan").await;
        f.clear_commands();

        let result = f.engine.move_to_trash(messages(inbox.id, &[plan.id])).await;
        if !safe {
            let err = result.unwrap_err();
            assert!(matches!(err, Error::Refused(_)), "{name}: {err:?}");
            assert_eq!(client(&err).code, ErrorCode::Refused);
            assert!(
                changing(&f.commands()).is_empty(),
                "{name}: {:?}",
                f.commands()
            );
            assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
            f.assert_no_drift().await;
            continue;
        }
        let report = result.unwrap();
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        assert_eq!(
            report.results[0].before, None,
            "{name}: moves report no flags"
        );
        let commands = changing(&f.commands());
        assert!(
            !commands.iter().any(|c| c.starts_with("EXPUNGE")),
            "{name}: plain EXPUNGE sent: {commands:?}"
        );
        if name.starts_with("move=true") {
            assert!(commands.iter().any(|c| c.starts_with("UID MOVE")), "{name}");
        } else {
            assert_eq!(
                commands,
                vec![
                    format!("UID COPY {} \"Trash\"", plan.uid),
                    format!("UID STORE {} +FLAGS.SILENT (\\Deleted)", plan.uid),
                    format!("UID EXPUNGE {}", plan.uid),
                ],
                "{name}"
            );
        }
        // Another client's \Deleted message is still there.
        assert!(f.server.uids("INBOX").contains(&lunch.uid), "{name}");

        // Locally: gone from INBOX; in Trash at once when COPYUID was reported.
        assert!(f.messages("INBOX").await.iter().all(|m| m.id != plan.id));
        let in_trash = f.messages("Trash").await;
        let with_uidplus = name.contains("uidplus=true");
        if with_uidplus {
            let moved_to = report.results[0]
                .moved_to
                .expect("COPYUID gives the new id");
            assert_eq!(in_trash.len(), 1, "{name}");
            assert_eq!(in_trash[0].id, moved_to);
            assert_eq!(in_trash[0].subject.as_deref(), Some("Plan"));
            // Counts follow at once.
            assert_eq!(f.folder("Trash").await.total_count, 1, "{name}");
        } else {
            assert!(report.results[0].moved_to.is_none(), "{name}");
            assert!(in_trash.is_empty(), "{name}: left for the next sync");
        }
        assert_eq!(f.folder("INBOX").await.total_count, 2, "{name}");

        // The next sync agrees with what was stored and fills in the rest.
        let report = f.engine.sync_account(f.account.id).await.unwrap();
        assert!(report.failed.is_empty(), "{name}: {:?}", report.failed);
        assert_eq!(f.messages("Trash").await.len(), 1, "{name}: no duplicate");
        f.assert_matches_server().await;
        f.assert_no_drift().await;
    }
}

#[tokio::test]
async fn moved_mail_stays_searchable_and_threads_with_its_new_folder() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    // Cache its body so its text is in the search index.
    f.engine.fetch_body(plan.id).await.unwrap();
    let find = |text: &str, folder: Option<FolderId>| {
        let mut query = SearchQuery::new(text);
        query.folder = folder;
        query
    };
    assert_eq!(
        f.engine
            .search(find("a@example.org", None))
            .await
            .unwrap()
            .items
            .len(),
        1
    );

    let report = f
        .engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    let moved = report.results[0].moved_to.unwrap();
    let trash = f.folder("Trash").await;
    // Search outside Trash no longer finds it; inside Trash it does, by body text.
    let outside = f.engine.search(find("a@example.org", None)).await.unwrap();
    assert_eq!(outside.items.len(), 0, "{outside:?}");
    let in_trash = f
        .engine
        .search(find("a@example.org", Some(trash.id)))
        .await
        .unwrap();
    assert_eq!(in_trash.items.len(), 1);
    // The body came along: no download needed.
    f.clear_commands();
    f.engine.fetch_body(moved).await.unwrap();
    assert!(f.commands().is_empty(), "{:?}", f.commands());
    // In Trash it is not part of the Inbox conversation any more.
    let moved_summary = f.engine.message(moved).await.unwrap();
    assert_ne!(moved_summary.conversation_id, plan.conversation_id);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn archive_without_an_archive_folder_says_so() {
    let f = setup_with(FakeConfig::default(), EngineLimits::default(), |_| {}).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    // "Archive" without \Archive on a SPECIAL-USE server is just a folder.
    assert!(f
        .folders()
        .await
        .iter()
        .all(|x| x.role != Some(FolderRole::Archive)));
    let plan = f.message("INBOX", "Plan").await;
    let logins = f.server.with(|s| s.logins);
    let err = f
        .engine
        .archive(messages(inbox.id, &[plan.id]))
        .await
        .unwrap_err();
    let mail = client(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert_eq!(mail.field, Some("target"));
    assert_eq!(mail.message, "This account has no Archive folder.");
    assert_eq!(f.server.with(|s| s.logins), logins, "nothing contacted");

    // Moving to the folder explicitly works.
    let archive = f.folder("Archive").await;
    let report = f
        .engine
        .move_messages(
            messages(inbox.id, &[plan.id]),
            MoveTarget::Folder(archive.id),
        )
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    assert_eq!(report.target, Some(archive.id));
    f.assert_no_drift().await;
}

#[tokio::test]
async fn archive_moves_to_the_archive_folder() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let thread = f.conversation_of("INBOX", "Plan").await;
    let report = f
        .engine
        .archive(conversations(inbox.id, &[thread]))
        .await
        .unwrap();
    assert_eq!(
        outcomes(&report),
        [ActionOutcome::Done, ActionOutcome::Done]
    );
    let archived = f.messages("Archiv").await;
    assert_eq!(archived.len(), 2);
    // Still one conversation in Archive (same thread scope as Inbox).
    assert_eq!(archived[0].conversation_id, archived[1].conversation_id);
    assert_eq!(f.messages("INBOX").await.len(), 1);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn nothing_is_deleted_permanently() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    let trash = f.folder("Trash").await;
    let in_trash = f.message("Trash", "Plan").await;
    f.clear_commands();
    let err = f
        .engine
        .move_to_trash(messages(trash.id, &[in_trash.id]))
        .await
        .unwrap_err();
    let mail = client(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert!(
        mail.message.contains("does not delete mail permanently"),
        "{mail:?}"
    );
    assert_eq!(f.commands(), Vec::<String>::new());
    // From Trash, only moving back.
    let report = f
        .engine
        .move_messages(messages(trash.id, &[in_trash.id]), MoveTarget::Inbox)
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    assert_eq!(f.messages("INBOX").await.len(), 3);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn junk_and_not_junk_set_keywords_where_allowed() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.clear_commands();
    f.engine
        .mark_junk(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    let spam = f.folder("Spam").await;
    let junk = f.message("Spam", "Plan").await;
    // The move first; the keywords then on the copy in Junk, never on the
    // message while it is still in the Inbox.
    let commands = changing(&f.commands());
    assert_eq!(
        commands,
        vec![
            format!("UID MOVE {} \"Spam\"", plan.uid),
            format!("UID STORE {} +FLAGS.SILENT ($Junk)", junk.uid),
            format!("UID STORE {} -FLAGS.SILENT ($NotJunk)", junk.uid),
        ]
    );
    assert!(
        f.commands()
            .contains(&"SELECT \"Spam\" (CONDSTORE)".to_owned()),
        "{:?}",
        f.commands()
    );
    assert!(
        junk.flags.keywords.contains(&"$Junk".to_owned()) || {
            // The stored copy carries the flags it had; the sync brings $Junk.
            f.engine.sync_account(f.account.id).await.unwrap();
            f.message("Spam", "Plan")
                .await
                .flags
                .keywords
                .contains(&"$Junk".to_owned())
        }
    );
    let server_flags = f.server.flags("Spam", junk.uid).unwrap();
    assert!(server_flags.contains(&"$Junk".to_owned()));
    // Junk is its own conversation scope.
    assert_ne!(junk.conversation_id, plan.conversation_id);

    // Not junk only from Junk, back to the Inbox.
    let lunch = f.message("INBOX", "Lunch").await;
    let err = f
        .engine
        .mark_not_junk(messages(inbox.id, &[lunch.id]))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::InvalidInput);
    let junk = f.message("Spam", "Plan").await;
    let report = f
        .engine
        .mark_not_junk(messages(spam.id, &[junk.id]))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    let back = f.message("INBOX", "Plan").await;
    let server_flags = f.server.flags("INBOX", back.uid).unwrap();
    assert!(server_flags.contains(&"$NotJunk".to_owned()));
    assert!(!server_flags.contains(&"$Junk".to_owned()));
    // Back in the Inbox conversation with its reply.
    assert_eq!(
        back.conversation_id,
        f.message("INBOX", "Re: Plan").await.conversation_id
    );
    f.assert_no_drift().await;

    // A folder that does not allow keywords: the move still happens, no keyword.
    f.server
        .with(|s| s.permanent_flags = PermanentFlags::NoKeywords);
    f.clear_commands();
    f.engine
        .mark_junk(messages(inbox.id, &[lunch.id]))
        .await
        .unwrap();
    assert!(
        changing(&f.commands()).iter().all(|c| !c.contains("Junk")),
        "{:?}",
        f.commands()
    );

    // A move into Junk the server refuses leaves no $Junk on the message that
    // stays in the Inbox.
    f.server.with(|s| {
        s.permanent_flags = PermanentFlags::All;
        s.fail
            .push(("UID MOVE".into(), "NO [SERVERBUG] Oops".into()));
    });
    let reply = f.message("INBOX", "Re: Plan").await;
    f.engine
        .mark_junk(messages(inbox.id, &[reply.id]))
        .await
        .unwrap_err();
    let flags = f.server.flags("INBOX", reply.uid).unwrap();
    assert!(!flags.iter().any(|x| x == "$Junk"), "{flags:?}");
}

#[tokio::test]
async fn refusals_by_the_server_change_nothing() {
    let f = setup(FakeConfig::default()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let before = f.state().await;

    // A read-only folder.
    f.server.with(|s| s.read_only.push("INBOX".into()));
    let err = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Refused(_)), "{err:?}");
    assert!(client(&err).message.contains("read-only"));
    f.server.with(|s| s.read_only.clear());

    // NOPERM and CANNOT on the change itself.
    for (verb, code, text) in [
        ("UID STORE", "NOPERM", "does not allow"),
        ("UID MOVE", "NOPERM", "does not allow"),
        ("UID MOVE", "CANNOT", "cannot carry out"),
    ] {
        f.server.with(|s| {
            s.fail
                .push((verb.into(), format!("NO [{code}] Not for you")));
        });
        let err = if verb == "UID STORE" {
            f.engine
                .set_flags(messages(inbox.id, &[plan.id]), flagged(true))
                .await
                .unwrap_err()
        } else {
            f.engine
                .move_to_trash(messages(inbox.id, &[plan.id]))
                .await
                .unwrap_err()
        };
        assert!(matches!(err, Error::Refused(_)), "{verb} {code}: {err:?}");
        assert!(client(&err).message.contains(text), "{err:?}");
    }
    assert_eq!(f.state().await, before);
    f.assert_matches_server().await;

    // Another failure is a server error, not a refusal.
    f.server.with(|s| {
        s.fail
            .push(("UID MOVE".into(), "NO [SERVERBUG] Oops".into()));
    });
    let err = f
        .engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::ServerRejected);
    assert_eq!(f.state().await, before);
}

#[tokio::test]
async fn a_failed_expunge_without_move_reports_copied_not_removed() {
    let f = setup(FakeConfig {
        move_ext: false,
        ..FakeConfig::default()
    })
    .await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    f.server.with(|s| {
        s.fail
            .push(("UID EXPUNGE".into(), "NO [SERVERBUG] Disk full".into()));
    });
    let report = f
        .engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::CopiedNotRemoved]);
    // The original stays, without the \Deleted the fallback set.
    let flags = f.server.flags("INBOX", plan.uid).unwrap();
    assert!(!flags.iter().any(|x| x == "\\Deleted"), "{flags:?}");
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    // The copy is in Trash on the server; the next sync shows it.
    assert_eq!(f.server.uids("Trash").len(), 1);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.messages("Trash").await.len(), 1);
    f.assert_no_drift().await;
}

// ----------------------------------------------------------------- limits

#[tokio::test]
async fn requests_over_the_cap_are_refused_before_anything_happens() {
    let limits = EngineLimits {
        max_action_messages: 2,
        ..EngineLimits::default()
    };
    let f = setup_with(FakeConfig::default(), limits, |_| {}).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let ids: Vec<MessageId> = f.messages("INBOX").await.iter().map(|m| m.id).collect();
    assert_eq!(ids.len(), 3);
    let logins = f.server.with(|s| s.logins);
    let err = f
        .engine
        .set_flags(messages(inbox.id, &ids), seen(true))
        .await
        .unwrap_err();
    let mail = client(&err);
    assert_eq!(mail.code, ErrorCode::InvalidInput);
    assert_eq!(mail.field, Some("messages"));
    // Counted after expanding conversations: two conversations, three messages.
    let threads: Vec<ConversationId> = {
        let mut t: Vec<ConversationId> = f
            .messages("INBOX")
            .await
            .iter()
            .map(|m| m.conversation_id)
            .collect();
        t.dedup();
        t
    };
    assert_eq!(threads.len(), 2);
    let err = f
        .engine
        .move_to_trash(conversations(inbox.id, &threads))
        .await
        .unwrap_err();
    assert_eq!(client(&err).field, Some("messages"));
    assert_eq!(f.server.with(|s| s.logins), logins, "nothing contacted");

    // Empty selections and changes are refused too.
    let err = f
        .engine
        .set_flags(messages(inbox.id, &[]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::InvalidInput);
    let err = f
        .engine
        .set_flags(messages(inbox.id, &ids[..1]), FlagChange::default())
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn an_action_waits_for_a_running_sync_then_gives_up() {
    let limits = EngineLimits {
        action_lock_wait: Duration::from_millis(200),
        ..EngineLimits::default()
    };
    let f = setup_with(FakeConfig::default(), limits, |_| {}).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let hold = Hold::new("LIST");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let sync = tokio::spawn(async move { engine.sync_account(account).await });
    hold.reached.notified().await;
    let err = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Busy, "{err:?}");
    hold.release.notify_one();
    sync.await.unwrap().unwrap();
    // Once the sync is done, the action goes through.
    f.engine
        .set_flags(messages(inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap();
    f.assert_no_drift().await;
}

/// A background sync holding the account gives way to a mail action at once
/// (it ends as busy), where a manual sync makes the action wait; a manual sync
/// meeting a background sync is refused as busy, as when any sync runs.
#[tokio::test]
async fn a_background_sync_gives_way_to_a_mail_action() {
    // Long enough that the action could only fail by waiting it out.
    let limits = EngineLimits {
        action_lock_wait: Duration::from_secs(120),
        ..EngineLimits::default()
    };
    let f = setup_with(FakeConfig::default(), limits, |_| {}).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let hold = Hold::new("LIST");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let flushes = f.engine.html_flushes();
    let background = tokio::spawn(async move { engine.sync_account_in_background(account).await });
    hold.reached.notified().await;
    // A manual sync meanwhile: busy, as when any sync runs.
    let err = f.engine.sync_account(f.account.id).await.unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Busy, "{err:?}");
    // The action does not wait for the held sync: the background sync ends.
    let report = tokio::time::timeout(
        Duration::from_secs(60),
        f.engine
            .set_flags(messages(inbox.id, &[plan.id]), seen(true)),
    )
    .await
    .expect("the action did not wait for the background sync")
    .unwrap();
    assert_eq!(report.results.len(), 1);
    let err = background.await.unwrap().unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::Busy, "{err:?}");
    // Giving way is not a failed sync: the remembered display outcomes stay.
    assert_eq!(f.engine.html_flushes(), flushes);
    // The next background sync works as usual.
    f.server.with(|s| s.hold = None);
    hold.release.notify_one();
    f.engine
        .sync_account_in_background(f.account.id)
        .await
        .unwrap();
    f.assert_no_drift().await;
}

/// A background sync gives way only to work that waits for the account while
/// it holds it: actions that waited and finished before it started (also one
/// cancelled while it waited) do not end it.
#[tokio::test]
async fn a_background_sync_ignores_actions_that_ended_before_it() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    // An action that ran before.
    f.engine
        .set_flags(messages(inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap();
    // An action that waited for a sync and was dropped while it waited.
    let hold = Hold::new("LIST");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let manual = tokio::spawn(async move { engine.sync_account(account).await });
    hold.reached.notified().await;
    let waiting = tokio::time::timeout(
        Duration::from_millis(50),
        f.engine
            .set_flags(messages(inbox.id, &[plan.id]), seen(false)),
    )
    .await;
    assert!(waiting.is_err(), "the action did not wait for the sync");
    f.server.with(|s| s.hold = None);
    hold.release.notify_one();
    manual.await.unwrap().unwrap();
    // Neither ends the next background sync.
    f.engine
        .sync_account_in_background(f.account.id)
        .await
        .unwrap();
    f.assert_no_drift().await;
}

#[tokio::test]
async fn folders_that_cannot_hold_messages_are_refused() {
    let f = setup(FakeConfig::default()).await;
    let projects = f.folder("Projects").await;
    assert!(!projects.selectable);
    let plan = f.message("INBOX", "Plan").await;
    let err = f
        .engine
        .set_flags(messages(projects.id, &[plan.id]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::InvalidInput);
    let inbox = f.folder("INBOX").await;
    let err = f
        .engine
        .move_messages(
            messages(inbox.id, &[plan.id]),
            MoveTarget::Folder(projects.id),
        )
        .await
        .unwrap_err();
    let mail = client(&err);
    assert_eq!(
        (mail.code, mail.field),
        (ErrorCode::InvalidInput, Some("target"))
    );
    let err = f
        .engine
        .move_messages(messages(inbox.id, &[plan.id]), MoveTarget::Folder(inbox.id))
        .await
        .unwrap_err();
    assert_eq!(client(&err).field, Some("target"));
    // An unknown target folder is not found.
    let err = f
        .engine
        .move_messages(
            messages(inbox.id, &[plan.id]),
            MoveTarget::Folder(FolderId(9_999)),
        )
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::NotFound);
}

#[tokio::test]
async fn folder_names_cannot_inject_commands() {
    let evil = "Evil\" (\\Deleted) UID EXPUNGE 1:* \\ {5}";
    let f = setup_with(FakeConfig::default(), EngineLimits::default(), |s| {
        s.add_mailbox(evil, None);
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let target = f.folder(evil).await;
    let plan = f.message("INBOX", "Plan").await;
    f.clear_commands();
    let report = f
        .engine
        .move_messages(
            messages(inbox.id, &[plan.id]),
            MoveTarget::Folder(target.id),
        )
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    // One MOVE naming the whole folder; nothing else was run.
    let commands = changing(&f.commands());
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].starts_with(&format!("UID MOVE {} ", plan.uid)));
    assert_eq!(f.server.uids(evil).len(), 1);
    assert_eq!(f.server.uids("INBOX").len(), 2);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn another_accounts_folder_is_not_a_target() {
    let f = setup(FakeConfig::default()).await;
    // A second account of the same owner, on its own server.
    let other = FakeServer::start(FakeConfig {
        user: "ada2@example.org".into(),
        ..FakeConfig::default()
    })
    .await;
    let mut config = AccountConfig::mailcow("Ada", "ada2@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", other.port, TransportSecurity::None);
    let second = f
        .engine
        .add_account(
            config,
            Secret::from(FakeConfig::default().password.as_str()),
        )
        .await
        .unwrap();
    let foreign_inbox = f
        .engine
        .list_folders(second.id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap();
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let err = f
        .engine
        .move_messages(
            messages(inbox.id, &[plan.id]),
            MoveTarget::Folder(foreign_inbox.id),
        )
        .await
        .unwrap_err();
    let mail = client(&err);
    assert_eq!(
        (mail.code, mail.field),
        (ErrorCode::InvalidInput, Some("target"))
    );
    assert!(other.with(|s| s.commands.iter().all(|c| !c.starts_with("UID"))));
    // A message of the first account named in the second account's folder is
    // not found.
    let err = f
        .engine
        .set_flags(messages(foreign_inbox.id, &[plan.id]), seen(true))
        .await
        .unwrap_err();
    assert_eq!(client(&err).code, ErrorCode::NotFound);
}

// ------------------------------------------------------- cut-off actions

fn copy_fallback() -> FakeConfig {
    FakeConfig {
        move_ext: false,
        ..FakeConfig::default()
    }
}

/// Like [`setup`], with `limits`.
async fn setup_limited(config: FakeConfig, limits: EngineLimits) -> Fixture {
    let f = setup_with(config, limits, |s| {
        s.add_mailbox("Archiv", Some("\\Archive"));
        s.add_mailbox("Spam", Some("\\Junk"));
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    f
}

fn has_deleted(f: &Fixture, uid: u32) -> bool {
    f.server
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|x| x == "\\Deleted")
}

/// Moves "Plan" to Trash and returns it with its outcome.
async fn trash_plan(f: &Fixture) -> (MessageSummary, ActionOutcome) {
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let report = f
        .engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    let outcomes = outcomes(&report);
    assert_eq!(outcomes.len(), 1);
    (plan, outcomes[0])
}

/// After a cut-off move: the next sync shows the server's state.
async fn assert_sync_repairs(f: &Fixture) {
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    f.assert_matches_server().await;
    f.assert_no_drift().await;
}

#[tokio::test]
async fn a_move_finishes_and_is_stored_when_the_caller_goes_away() {
    let f = setup(copy_fallback()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let hold = Hold::new("UID EXPUNGE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let selection = messages(inbox.id, &[plan.id]);
    let caller = tokio::spawn(async move { engine.move_to_trash(selection).await });
    hold.reached.notified().await;
    // The caller (a closed tab, a request time-out) goes away mid-move.
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    hold.release.notify_one();
    let mut stored = false;
    for _ in 0..100 {
        if !f.messages("INBOX").await.iter().any(|m| m.id == plan.id) {
            stored = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(stored, "the move's store update did not happen");
    assert!(!f.server.uids("INBOX").contains(&plan.uid));
    let trash = f.messages("Trash").await;
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].subject.as_deref(), Some("Plan"));
    f.assert_no_drift().await;
}

#[tokio::test]
async fn a_move_cut_off_by_the_time_limit_clears_deleted_again() {
    let limits = EngineLimits {
        action_timeout: Duration::from_secs(1),
        flag_action_timeout: Duration::from_secs(1),
        ..EngineLimits::default()
    };
    let f = setup_limited(copy_fallback(), limits).await;
    let hold = Hold::new("UID EXPUNGE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let logins = f.server.with(|s| s.logins);
    let (plan, outcome) = trash_plan(&f).await;
    assert_eq!(outcome, ActionOutcome::CopiedNotRemoved);
    // Reconnected once and cleared the mark on exactly that message.
    assert_eq!(f.server.with(|s| s.logins), logins + 2);
    assert!(f
        .commands()
        .contains(&format!("UID STORE {} -FLAGS.SILENT (\\Deleted)", plan.uid)));
    assert!(!has_deleted(&f, plan.uid));
    // The stalled expunge, carried out late, removes nothing.
    hold.release.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(f.server.uids("INBOX").contains(&plan.uid));
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    assert_eq!(f.server.uids("Trash").len(), 1);
    assert_sync_repairs(&f).await;
    assert_eq!(f.messages("Trash").await.len(), 1);
}

#[tokio::test]
async fn a_connection_lost_after_the_copy_leaves_the_original() {
    // Lost before the copy was confirmed: unknown.
    let f = setup(copy_fallback()).await;
    f.server.with(|s| s.drop_after = Some("UID COPY".into()));
    let (plan, outcome) = trash_plan(&f).await;
    assert_eq!(outcome, ActionOutcome::Unknown);
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    assert!(!has_deleted(&f, plan.uid));
    assert_sync_repairs(&f).await;
    assert_eq!(f.messages("Trash").await.len(), 1);

    // Lost after the copy was confirmed, before the \Deleted mark.
    let f = setup(copy_fallback()).await;
    f.server.with(|s| s.drop_before = Some("UID STORE".into()));
    let (plan, outcome) = trash_plan(&f).await;
    assert_eq!(outcome, ActionOutcome::CopiedNotRemoved);
    assert!(!has_deleted(&f, plan.uid));
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    assert_sync_repairs(&f).await;
    assert_eq!(f.messages("Trash").await.len(), 1);
}

#[tokio::test]
async fn a_connection_lost_after_the_deleted_mark_clears_it_again() {
    let f = setup(copy_fallback()).await;
    f.server.with(|s| s.drop_after = Some("UID STORE".into()));
    let logins = f.server.with(|s| s.logins);
    let (plan, outcome) = trash_plan(&f).await;
    assert_eq!(outcome, ActionOutcome::CopiedNotRemoved);
    assert_eq!(f.server.with(|s| s.logins), logins + 2, "reconnected once");
    assert!(!has_deleted(&f, plan.uid));
    assert!(f.server.uids("INBOX").contains(&plan.uid));
    assert_sync_repairs(&f).await;
}

#[tokio::test]
async fn a_failed_undelete_is_reported_as_marked_deleted() {
    let f = setup(copy_fallback()).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let hold = Hold::new("UID EXPUNGE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let selection = messages(inbox.id, &[plan.id]);
    let mover = tokio::spawn(async move { engine.move_to_trash(selection).await });
    hold.reached.notified().await;
    // The expunge is lost with the connection, and clearing the mark afterwards
    // is refused.
    f.server.with(|s| {
        s.drop_before = Some("UID EXPUNGE".into());
        s.fail
            .push(("UID STORE".into(), "NO [SERVERBUG] Try later".into()));
    });
    hold.release.notify_one();
    let report = mover.await.unwrap().unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::CopiedMarkedDeleted]);
    assert!(
        has_deleted(&f, plan.uid),
        "the mark is still there, as reported"
    );
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    let sync = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(sync.failed.is_empty(), "{:?}", sync.failed);
    f.assert_matches_server().await;
}

#[tokio::test]
async fn a_move_cut_off_with_move_is_unknown_and_resynced() {
    let f = setup(FakeConfig::default()).await;
    f.server.with(|s| s.drop_after = Some("UID MOVE".into()));
    let (plan, outcome) = trash_plan(&f).await;
    assert_eq!(outcome, ActionOutcome::Unknown);
    // Nothing is assumed locally; the next sync shows where it went.
    assert!(f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    assert!(!f.server.uids("INBOX").contains(&plan.uid));
    assert_sync_repairs(&f).await;
    assert!(!f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    assert_eq!(f.messages("Trash").await.len(), 1);
}

#[tokio::test]
async fn a_move_refused_after_moving_is_unknown_and_resynced() {
    for (name, config) in [
        ("move", FakeConfig::default()),
        (
            "move without uidplus",
            FakeConfig {
                uidplus: false,
                ..FakeConfig::default()
            },
        ),
    ] {
        let f = setup(config).await;
        // Carried out, then answered NO.
        f.server.with(|s| {
            s.fail_after
                .push(("UID MOVE".into(), "NO [SERVERBUG] Partly done".into()));
        });
        let (_, outcome) = trash_plan(&f).await;
        assert_eq!(outcome, ActionOutcome::Unknown, "{name}");
        assert_sync_repairs(&f).await;
        assert_eq!(f.messages("Trash").await.len(), 1, "{name}");
    }
}

#[tokio::test]
async fn a_failed_check_after_a_move_is_unknown_without_copyuid() {
    for (uidplus, expected) in [(false, ActionOutcome::Unknown), (true, ActionOutcome::Done)] {
        let f = setup(FakeConfig {
            uidplus,
            ..FakeConfig::default()
        })
        .await;
        // The move completes; the check of what is left is lost.
        f.server.with(|s| s.drop_before = Some("UID SEARCH".into()));
        let (_, outcome) = trash_plan(&f).await;
        assert_eq!(outcome, expected, "uidplus={uidplus}");
        assert_sync_repairs(&f).await;
        assert_eq!(f.messages("Trash").await.len(), 1);
    }
}

#[tokio::test]
async fn a_slow_flag_change_ends_at_its_own_time_limit() {
    let limits = EngineLimits {
        flag_action_timeout: Duration::from_millis(500),
        ..EngineLimits::default()
    };
    let f = setup_limited(FakeConfig::default(), limits).await;
    let inbox = f.folder("INBOX").await;
    let plan = f.message("INBOX", "Plan").await;
    let hold = Hold::new("UID STORE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let started = tokio::time::Instant::now();
    let err = f
        .engine
        .set_flags(messages(inbox.id, &[plan.id]), flagged(true))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    hold.release.notify_one();
}

#[tokio::test]
async fn long_selections_are_split_into_bounded_commands() {
    let f = setup_with(FakeConfig::default(), EngineLimits::default(), |_| {}).await;
    // UIDs 1..=600: odd ones in one thread, even ones in another, so one
    // conversation is 300 scattered UIDs (a set of more than 1000 bytes).
    for uid in 1..=600u32 {
        let (root, subject) = if uid % 2 == 1 {
            ("odd@example.org", "Odd")
        } else {
            ("even@example.org", "Even")
        };
        let spec = if uid <= 2 {
            Spec::new(root, subject)
        } else {
            Spec::new(&format!("m{uid}@example.org"), &format!("Re: {subject}"))
                .reply_to(root, &[root])
        };
        assert_eq!(f.server.add("INBOX", &spec), uid);
    }
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let odd = f.conversation_of("INBOX", "Odd").await;
    f.clear_commands();
    let report = f
        .engine
        .set_flags(conversations(inbox.id, &[odd]), flagged(true))
        .await
        .unwrap();
    assert_eq!(report.results.len(), 300);
    assert!(outcomes(&report).iter().all(|o| *o == ActionOutcome::Done));
    assert_eq!(changing(&f.commands()).len(), 2, "{:?}", f.commands());
    let report = f
        .engine
        .move_to_trash(conversations(inbox.id, &[odd]))
        .await
        .unwrap();
    assert!(outcomes(&report).iter().all(|o| *o == ActionOutcome::Done));
    let commands = f.commands();
    let moves = commands
        .iter()
        .filter(|c| c.starts_with("UID MOVE"))
        .count();
    assert_eq!(moves, 2);
    for c in commands.iter().filter(|c| c.starts_with("UID ")) {
        let set = c.split(' ').nth(2).unwrap_or_default();
        assert!(set.len() <= 1000, "{} bytes in {c:.60}", set.len());
    }
    assert_eq!(f.server.uids("INBOX").len(), 300);
    assert_eq!(f.server.uids("Trash").len(), 300);
    f.assert_no_drift().await;
}

// ------------------------------------------------------ COPYUID and sync

#[tokio::test]
async fn a_copyuid_naming_another_stored_message_is_not_trusted() {
    let f = setup(FakeConfig::default()).await;
    f.server.add("Trash", &Spec::new("old@example.org", "Old"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let old = f.message("Trash", "Old").await;
    let plan = f.message("INBOX", "Plan").await;
    // The server claims Plan's copy is the stored "Old".
    f.server.with(|s| {
        s.copyuid_override = Some(format!("[COPYUID 1000 {} {}] ", plan.uid, old.uid));
    });
    let inbox = f.folder("INBOX").await;
    let report = f
        .engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    assert_eq!(outcomes(&report), [ActionOutcome::Done]);
    assert_eq!(report.results[0].moved_to, None);
    // "Old" keeps its own row and flags; Plan left INBOX.
    let kept = f.message("Trash", "Old").await;
    assert_eq!((kept.id, kept.flags), (old.id, old.flags));
    assert!(!f.messages("INBOX").await.iter().any(|m| m.id == plan.id));
    let sync = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(sync.failed.is_empty(), "{:?}", sync.failed);
    let subjects: Vec<String> = f
        .messages("Trash")
        .await
        .into_iter()
        .map(|m| m.subject.unwrap_or_default())
        .collect();
    assert_eq!(subjects, ["Old", "Plan"]);
    f.assert_no_drift().await;
}

#[tokio::test]
async fn the_next_sync_replaces_a_copy_stored_under_a_wrong_uid() {
    let f = setup(FakeConfig::default()).await;
    // Another client puts a message into Trash; it is not synced yet.
    let intruder = f
        .server
        .add("Trash", &Spec::new("x@example.org", "Intruder"));
    let plan = f.message("INBOX", "Plan").await;
    f.server.with(|s| {
        s.copyuid_override = Some(format!("[COPYUID 1000 {} {intruder}] ", plan.uid));
    });
    let inbox = f.folder("INBOX").await;
    f.engine
        .move_to_trash(messages(inbox.id, &[plan.id]))
        .await
        .unwrap();
    // Stored under the UID the server named, which is another message.
    let sync = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(sync.failed.is_empty(), "{:?}", sync.failed);
    let trash: Vec<(u32, String)> = f
        .messages("Trash")
        .await
        .into_iter()
        .map(|m| (m.uid, m.subject.unwrap_or_default()))
        .collect();
    assert_eq!(
        trash,
        [
            (intruder, "Intruder".to_owned()),
            (intruder + 1, "Plan".to_owned())
        ]
    );
    f.assert_no_drift().await;
}

#[tokio::test]
async fn a_stored_copy_missing_on_the_server_is_removed_by_the_next_sync() {
    let mut checked = 0;
    for (name, config) in configs() {
        let f = setup(config).await;
        let plan = f.message("INBOX", "Plan").await;
        // The server names a copy UID that does not exist (the real copy is 1).
        f.server.with(|s| {
            s.copyuid_override = Some(format!("[COPYUID 1000 {} 50] ", plan.uid));
        });
        let inbox = f.folder("INBOX").await;
        let Ok(report) = f.engine.move_to_trash(messages(inbox.id, &[plan.id])).await else {
            // Without MOVE and UIDPLUS nothing moves.
            continue;
        };
        assert_eq!(outcomes(&report), [ActionOutcome::Done], "{name}");
        let stored: Vec<u32> = f.messages("Trash").await.iter().map(|m| m.uid).collect();
        if stored != [50] {
            continue;
        }
        let sync = f.engine.sync_account(f.account.id).await.unwrap();
        assert!(sync.failed.is_empty(), "{name}: {:?}", sync.failed);
        let trash: Vec<(u32, String)> = f
            .messages("Trash")
            .await
            .into_iter()
            .map(|m| (m.uid, m.subject.unwrap_or_default()))
            .collect();
        assert_eq!(trash, [(1, "Plan".to_owned())], "{name}");
        f.assert_no_drift().await;
        checked += 1;
    }
    assert!(checked >= 6, "only {checked} server kinds stored the copy");
}
