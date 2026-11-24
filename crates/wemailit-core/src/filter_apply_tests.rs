//! Apply To Mail Already Here ([`crate::filter_apply`]) against the fake IMAP
//! server: every condition kind on stored mail, the cap, Forward To and Copy
//! To never applied, Delete as a move to Trash, and the refusals.

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope};
use crate::error::ErrorCode;
use crate::filter_apply::{ApplyMode, ApplyOutcome, NotApplied};
use crate::imap::fake::{FakeConfig, FakeServer, Spec};
use crate::imap::session::Connector;
use crate::model::{Account, Folder, MessageSummary, Paging};
use crate::secret::Secret;
use crate::sieve::{Action, Condition, MatchKind, Rule, SizeOp, SizeUnit, TextOp};
use crate::smtp::client::SmtpConnector;
use crate::tls::TlsSource;

struct Fixture {
    server: FakeServer,
    engine: Scope,
    account: Account,
}

fn spec(from: &str, subject: &str, n: u32) -> Spec {
    Spec {
        from: from.into(),
        ..Spec::new(&format!("m{n}@example.org"), subject)
            .date(&format!("Mon, 03 Jun 2024 {:02}:00:00 +0000", n % 24))
    }
}

async fn setup_with(limits: EngineLimits, prepare: impl FnOnce(&FakeServer)) -> Fixture {
    let config = FakeConfig::default();
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    server.add_mailbox("Invoices", None);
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
    engine.sync_account(account.id).await.unwrap();
    Fixture {
        server,
        engine,
        account,
    }
}

async fn setup() -> Fixture {
    setup_with(EngineLimits::default(), |s| {
        s.add("INBOX", &spec("billing@okafor.example", "Invoice #4471", 1));
        s.add("INBOX", &spec("Billing@Okafor.example", "Invoice #4472", 2));
        s.add(
            "INBOX",
            &spec("news@lists.example", "Weekly News", 3).with_attachment(),
        );
        s.add("INBOX", &spec("hiro@example.org", "Re: DKIM", 4).seen());
    })
    .await
}

fn rule(match_kind: MatchKind, conditions: Vec<Condition>, actions: Vec<Action>) -> Rule {
    Rule {
        id: "r1".into(),
        name: "Test".into(),
        enabled: true,
        match_kind,
        conditions,
        actions,
        stop: false,
    }
}

fn from_is(v: &str) -> Condition {
    Condition::From {
        op: TextOp::Is,
        value: v.into(),
    }
}

impl Fixture {
    async fn folder(&self, name: &str) -> Folder {
        self.engine
            .list_folders(self.account.id)
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.name == name)
            .unwrap()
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
        out
    }

    fn commands(&self) -> Vec<String> {
        self.server.with(|s| s.commands.clone())
    }

    /// The commands that change mailboxes.
    fn changing(&self) -> Vec<String> {
        self.commands()
            .into_iter()
            .filter(|c| {
                [
                    "UID STORE",
                    "STORE",
                    "UID MOVE",
                    "UID COPY",
                    "COPY",
                    "UID EXPUNGE",
                    "EXPUNGE",
                    "APPEND",
                ]
                .iter()
                .any(|v| c.starts_with(v))
            })
            .collect()
    }

    async fn count(&self, r: &Rule) -> crate::filter_apply::RuleApplication {
        self.engine
            .apply_filter_rule(self.account.id, r.clone(), ApplyMode::Count)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn every_condition_kind_is_counted_on_stored_mail() {
    let f = setup().await;
    let read = vec![Action::MarkRead];
    let cases: Vec<(Vec<Condition>, MatchKind, u32)> = vec![
        // From, ignoring ASCII case.
        (vec![from_is("billing@okafor.example")], MatchKind::All, 2),
        (
            vec![Condition::From {
                op: TextOp::EndsWith,
                value: "@lists.example".into(),
            }],
            MatchKind::All,
            1,
        ),
        // To Or Cc: every message is to ada@example.org.
        (
            vec![Condition::ToOrCc {
                op: TextOp::BeginsWith,
                value: "ADA@".into(),
            }],
            MatchKind::All,
            4,
        ),
        // Subject, as a pattern.
        (
            vec![Condition::Subject {
                op: TextOp::MatchesPattern,
                value: "Invoice #44?1".into(),
            }],
            MatchKind::All,
            1,
        ),
        // Size: every test message is far under 1 MB, none over it.
        (
            vec![Condition::Size {
                op: SizeOp::SmallerThan,
                amount: 1,
                unit: SizeUnit::Mb,
            }],
            MatchKind::All,
            4,
        ),
        (
            vec![Condition::Size {
                op: SizeOp::LargerThan,
                amount: 1,
                unit: SizeUnit::Mb,
            }],
            MatchKind::All,
            0,
        ),
        (vec![Condition::HasAttachment], MatchKind::All, 1),
        // All and Any.
        (
            vec![Condition::HasAttachment, from_is("hiro@example.org")],
            MatchKind::All,
            0,
        ),
        (
            vec![Condition::HasAttachment, from_is("hiro@example.org")],
            MatchKind::Any,
            2,
        ),
    ];
    for (conditions, kind, expected) in cases {
        let r = rule(kind, conditions.clone(), read.clone());
        let counted = f.count(&r).await;
        assert_eq!(counted.outcome, ApplyOutcome::Counted, "{conditions:?}");
        assert_eq!(counted.matched, expected, "{conditions:?}");
        assert_eq!(counted.total, 4);
        assert_eq!(counted.scanned, 4);
        assert_eq!(counted.cap, 1000);
        assert_eq!(counted.folder_name, "INBOX");
    }
    // Counting changes nothing on the server.
    assert_eq!(f.changing(), Vec::<String>::new());
}

#[tokio::test]
async fn a_rule_moves_and_marks_read_through_the_mail_actions() {
    let f = setup().await;
    let r = rule(
        MatchKind::All,
        vec![from_is("billing@okafor.example")],
        vec![
            Action::MarkRead,
            Action::MoveTo {
                folder: "Invoices".into(),
            },
        ],
    );
    let done = f
        .engine
        .apply_filter_rule(f.account.id, r, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(done.outcome, ApplyOutcome::Applied);
    assert_eq!((done.matched, done.changed, done.failed), (2, 2, 0));
    assert_eq!(done.remaining, 0);
    assert_eq!(done.not_applied, Vec::<NotApplied>::new());
    assert_eq!(f.server.uids("INBOX").len(), 2);
    assert_eq!(f.server.uids("Invoices").len(), 2);
    for uid in f.server.uids("Invoices") {
        let flags = f.server.flags("Invoices", uid).unwrap();
        assert!(flags.iter().any(|x| x == "\\Seen"), "{flags:?}");
    }
}

#[tokio::test]
async fn delete_is_a_move_to_trash_and_forward_and_copy_are_never_applied() {
    let f = setup().await;
    let r = rule(
        MatchKind::All,
        vec![Condition::Subject {
            op: TextOp::Contains,
            value: "invoice".into(),
        }],
        vec![
            Action::ForwardTo {
                address: "dana.family@example.net".into(),
            },
            Action::CopyTo {
                folder: "Invoices".into(),
            },
            Action::MoveToTrash {
                folder: "Trash".into(),
            },
        ],
    );
    let done = f
        .engine
        .apply_filter_rule(f.account.id, r, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(done.changed, 2);
    assert_eq!(
        done.not_applied,
        vec![NotApplied::ForwardTo, NotApplied::CopyTo]
    );
    // In Trash, not deleted; nothing copied to Invoices; no plain EXPUNGE,
    // no \Deleted (the fake has MOVE).
    assert_eq!(f.server.uids("Trash").len(), 2);
    assert_eq!(f.server.uids("Invoices").len(), 0);
    let changing = f.changing();
    assert_ne!(changing.len(), 0);
    assert!(
        changing
            .iter()
            .all(|c| c.starts_with("UID MOVE") && !c.contains("\\Deleted")),
        "{changing:?}"
    );

    // A rule that only forwards does nothing to old mail.
    let forward = rule(
        MatchKind::All,
        vec![from_is("hiro@example.org")],
        vec![Action::ForwardTo {
            address: "dana.family@example.net".into(),
        }],
    );
    let none = f
        .engine
        .apply_filter_rule(f.account.id, forward, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(none.outcome, ApplyOutcome::NothingToApply);
    assert_eq!(none.changed, 0);
    assert_eq!(none.not_applied, vec![NotApplied::ForwardTo]);
}

#[tokio::test]
async fn the_cap_leaves_the_rest_and_says_how_many() {
    let limits = EngineLimits {
        max_action_messages: 2,
        ..EngineLimits::default()
    };
    let f = setup_with(limits, |s| {
        for n in 1..=5 {
            s.add("INBOX", &spec("bulk@example.org", "Bulk", n));
        }
    })
    .await;
    let r = rule(
        MatchKind::All,
        vec![from_is("bulk@example.org")],
        vec![Action::Flag],
    );
    let done = f
        .engine
        .apply_filter_rule(f.account.id, r.clone(), ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(
        (done.matched, done.changed, done.remaining, done.cap),
        (5, 2, 3, 2)
    );
    // The newest first.
    let flagged: Vec<String> = f
        .messages("INBOX")
        .await
        .into_iter()
        .filter(|m| m.flags.flagged)
        .filter_map(|m| m.message_id_header)
        .collect();
    let mut flagged = flagged;
    flagged.sort();
    assert_eq!(flagged, vec!["m4@example.org", "m5@example.org"]);
    // Again: the flagged ones are left out, the next two are done.
    let again = f
        .engine
        .apply_filter_rule(f.account.id, r, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!((again.changed, again.remaining), (2, 1));
}

#[tokio::test]
async fn refusals_change_nothing() {
    let f = setup().await;
    // A Header cannot be checked on stored mail.
    let header = rule(
        MatchKind::Any,
        vec![
            from_is("billing@okafor.example"),
            Condition::Header {
                header: "List-Id".into(),
                op: TextOp::Contains,
                value: "news".into(),
            },
        ],
        vec![Action::MarkRead],
    );
    let refused = f
        .engine
        .apply_filter_rule(f.account.id, header, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(
        refused.outcome,
        ApplyOutcome::CannotCheck {
            header: "List-Id".into()
        }
    );
    // A folder the account lacks.
    let missing = rule(
        MatchKind::All,
        vec![from_is("billing@okafor.example")],
        vec![Action::MoveTo {
            folder: "Projects/Old Vendor".into(),
        }],
    );
    let refused = f
        .engine
        .apply_filter_rule(f.account.id, missing, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(
        refused.outcome,
        ApplyOutcome::FolderMissing {
            folder: "Projects/Old Vendor".into()
        }
    );
    // An invalid rule is an input error.
    let invalid = rule(MatchKind::All, Vec::new(), vec![Action::MarkRead]);
    let err = f
        .engine
        .apply_filter_rule(f.account.id, invalid, ApplyMode::Count)
        .await
        .unwrap_err();
    assert_eq!(
        crate::error::MailError::from_internal(&err, false).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(f.changing(), Vec::<String>::new());
}

/// Hostile patterns (no backtracking blow-up) over many long subjects finish
/// well within the check's time limit, and change nothing.
#[tokio::test]
async fn hostile_patterns_over_long_subjects_finish_in_time() {
    let long = "a".repeat(2000);
    let f = setup_with(EngineLimits::default(), |s| {
        for n in 1..=100 {
            s.add("INBOX", &spec("bulk@example.org", &long, n));
        }
    })
    .await;
    let subject = |op, value: String| Condition::Subject { op, value };
    let hostile = [
        subject(TextOp::MatchesPattern, format!("{}b", "*a".repeat(499))),
        subject(TextOp::MatchesPattern, format!("*{}b*", "?".repeat(990))),
        subject(TextOp::MatchesPattern, format!("*{}b*", "a".repeat(990))),
        subject(TextOp::Contains, format!("{}b", "a".repeat(998))),
        Condition::From {
            op: TextOp::MatchesPattern,
            value: format!("{}x", "*?".repeat(120)),
        },
    ];
    let conditions: Vec<Condition> = hostile.iter().cycle().take(50).cloned().collect();
    let r = rule(MatchKind::Any, conditions, vec![Action::Flag]);
    let started = std::time::Instant::now();
    let counted = f.count(&r).await;
    let took = started.elapsed();
    assert_eq!((counted.matched, counted.scanned), (0, 100));
    assert!(
        took < crate::filter_apply::SCAN_TIME,
        "{took:?}: the check must stay far from its time limit"
    );
    assert_eq!(f.changing(), Vec::<String>::new());
}

/// Past its time limit the check stops: busy, and nothing is changed.
#[tokio::test]
async fn the_check_stops_at_its_time_limit_and_changes_nothing() {
    let limits = EngineLimits {
        apply_scan_time: std::time::Duration::from_nanos(1),
        ..EngineLimits::default()
    };
    let f = setup_with(limits, |s| {
        s.add("INBOX", &spec("bulk@example.org", "Bulk", 1));
    })
    .await;
    let r = rule(
        MatchKind::All,
        vec![from_is("bulk@example.org")],
        vec![
            Action::MarkRead,
            Action::MoveTo {
                folder: "Invoices".into(),
            },
        ],
    );
    for mode in [ApplyMode::Count, ApplyMode::Apply] {
        let err = f
            .engine
            .apply_filter_rule(f.account.id, r.clone(), mode)
            .await
            .unwrap_err();
        assert_eq!(
            crate::error::MailError::from_internal(&err, false).code,
            ErrorCode::Busy,
            "{err:?}"
        );
    }
    assert_eq!(f.changing(), Vec::<String>::new());
}

/// One count or apply per person at a time: a second one while the first
/// runs is refused as busy (counting too); afterwards it works again.
#[tokio::test]
async fn a_second_check_while_one_runs_is_busy() {
    let f = setup().await;
    let hold = crate::imap::fake::Hold::new("UID MOVE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let moving = rule(
        MatchKind::All,
        vec![from_is("billing@okafor.example")],
        vec![Action::MoveTo {
            folder: "Invoices".into(),
        }],
    );
    let engine = f.engine.clone();
    let account = f.account.id;
    let first = tokio::spawn(async move {
        engine
            .apply_filter_rule(account, moving, ApplyMode::Apply)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), hold.reached.notified())
        .await
        .expect("the first apply reached the move");
    let counting = rule(
        MatchKind::All,
        vec![from_is("hiro@example.org")],
        vec![Action::Flag],
    );
    for mode in [ApplyMode::Count, ApplyMode::Apply] {
        let err = f
            .engine
            .apply_filter_rule(f.account.id, counting.clone(), mode)
            .await
            .unwrap_err();
        assert_eq!(
            crate::error::MailError::from_internal(&err, false).code,
            ErrorCode::Busy,
            "{err:?}"
        );
    }
    hold.release.notify_one();
    let done = first.await.unwrap().unwrap();
    assert_eq!(done.changed, 2);
    assert_eq!(f.count(&counting).await.matched, 1);
}

/// Delete without a Trash folder is Folder Missing (named as in the rule)
/// before anything is looked at or changed.
#[tokio::test]
async fn delete_without_trash_is_folder_missing_and_changes_nothing() {
    let f = setup_with(EngineLimits::default(), |s| {
        s.with(|st| st.mailboxes.retain(|m| m.name != "Trash"));
        s.add("INBOX", &spec("bulk@example.org", "Bulk", 1));
    })
    .await;
    assert!(f
        .engine
        .list_folders(f.account.id)
        .await
        .unwrap()
        .iter()
        .all(|x| x.role != Some(crate::model::FolderRole::Trash)));
    let r = rule(
        MatchKind::All,
        vec![from_is("bulk@example.org")],
        vec![
            Action::MarkRead,
            Action::MoveToTrash {
                folder: "Deleted Items".into(),
            },
        ],
    );
    let done = f
        .engine
        .apply_filter_rule(f.account.id, r, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(
        done.outcome,
        ApplyOutcome::FolderMissing {
            folder: "Deleted Items".into()
        }
    );
    assert_eq!((done.changed, done.matched), (0, 0));
    assert_eq!(f.changing(), Vec::<String>::new());
}

/// The move comes first: a refused move is an error with nothing changed
/// (no flag was set); flags refused after the move are counted, not an
/// error: the messages are moved, and counted as changed only in part.
#[tokio::test]
async fn a_failure_after_the_move_is_counted_and_a_refused_move_changes_nothing() {
    let f = setup().await;
    let r = rule(
        MatchKind::All,
        vec![from_is("billing@okafor.example")],
        vec![
            Action::MarkRead,
            Action::MoveTo {
                folder: "Invoices".into(),
            },
        ],
    );
    // The move refused: an error, and no STORE was sent.
    f.server.with(|s| {
        s.fail
            .push(("UID MOVE".into(), "NO [NOPERM] Permission denied".into()));
    });
    f.engine
        .apply_filter_rule(f.account.id, r.clone(), ApplyMode::Apply)
        .await
        .unwrap_err();
    assert_eq!(f.changing(), vec![f.changing()[0].clone()]);
    assert!(
        f.changing()[0].starts_with("UID MOVE"),
        "{:?}",
        f.changing()
    );
    assert_eq!(f.server.uids("Invoices").len(), 0);
    assert_eq!(f.server.uids("INBOX").len(), 4);

    // The flags refused after the move: a result, not an error.
    f.server.with(|s| {
        s.fail
            .push(("UID STORE".into(), "NO [NOPERM] Permission denied".into()));
    });
    let done = f
        .engine
        .apply_filter_rule(f.account.id, r, ApplyMode::Apply)
        .await
        .unwrap();
    assert_eq!(done.outcome, ApplyOutcome::Applied);
    assert_eq!(
        (done.matched, done.changed, done.failed, done.partly_changed),
        (2, 0, 2, 2)
    );
    assert_eq!(f.server.uids("Invoices").len(), 2);
    assert_eq!(f.server.uids("INBOX").len(), 2);
    for uid in f.server.uids("Invoices") {
        let flags = f.server.flags("Invoices", uid).unwrap();
        assert!(!flags.iter().any(|x| x == "\\Seen"), "{flags:?}");
    }
}
