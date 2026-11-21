//! Engine tests for sending: the fake SMTP server ([`crate::smtp::fake`]) for
//! submission and the fake IMAP server ([`crate::imap::fake`]) for the Sent copy.

use mail_parser::MessageParser;

use crate::compose::{Draft, DraftLink, OutgoingAttachment};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use std::time::Duration;

use crate::engine::{Engine, EngineLimits, IdempotencyKey, Scope};
use crate::error::Error;
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, Hold, Spec, TestCert};
use crate::imap::session::Connector;
use crate::model::{Account, EmailAddress, FolderRole, Paging, SendReport, SentCopy};
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::{config_with_roots, TlsSource};

struct Fixture {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    engine: Scope,
    account: Account,
}

fn addr(name: Option<&str>, address: &str) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: address.to_owned(),
    }
}

async fn setup_with(smtp_config: FakeSmtpConfig, smtp_security: TransportSecurity) -> Fixture {
    setup_full(smtp_config, smtp_security, EngineLimits::default()).await
}

async fn setup_full(
    smtp_config: FakeSmtpConfig,
    smtp_security: TransportSecurity,
    limits: EngineLimits,
) -> Fixture {
    let imap_config = FakeConfig::default();
    let password = imap_config.password.clone();
    let imap = FakeServer::start(imap_config).await;
    let smtp_tls = match &smtp_config.tls {
        FakeTls::None => TlsSource::Platform,
        _ => TlsSource::Fixed(config_with_roots(vec![SMTP_CERT.with(|c| c.cert.clone())]).unwrap()),
    };
    let smtp = FakeSmtpServer::start(smtp_config).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(smtp_tls, true),
        limits,
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", smtp.port, smtp_security);
    let account = engine
        .add_account(config, Secret::from(password.as_str()))
        .await
        .unwrap();
    Fixture {
        imap,
        smtp,
        engine,
        account,
    }
}

thread_local! {
    static SMTP_CERT: TestCert = TestCert::new(&["127.0.0.1"]);
}

async fn setup() -> Fixture {
    setup_with(FakeSmtpConfig::default(), TransportSecurity::None).await
}

fn draft() -> Draft {
    Draft {
        to: vec![addr(Some("Bob"), "bob@example.org")],
        subject: "Lunch?".into(),
        text: "Shall we?".into(),
        ..Draft::default()
    }
}

impl Fixture {
    /// Sends and waits for the Sent copy.
    async fn send(&self, draft: Draft) -> crate::Result<(SendReport, SentCopy)> {
        let outcome = self
            .engine
            .send_message(self.account.id, draft, None)
            .await?;
        Ok((outcome.report, outcome.sent_copy.outcome().await))
    }

    fn sent_messages(&self) -> Vec<(Vec<String>, Vec<u8>)> {
        self.imap.with(|s| {
            s.mailboxes
                .iter()
                .find(|m| m.name == "Sent")
                .map_or_default(|m| {
                    m.messages
                        .iter()
                        .map(|x| (x.flags.clone(), x.raw.clone()))
                        .collect()
                })
        })
    }
}

#[tokio::test]
async fn sends_a_reply_and_saves_it_to_sent() {
    let f = setup().await;
    f.imap.add(
        "INBOX",
        &Spec::new("a@example.org", "Plan").reply_to("root@example.org", &["root@example.org"]),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f
        .engine
        .list_folders(f.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap();
    let conversation = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap()
        .items[0]
        .id;
    let parent = f.engine.conversation(conversation).await.unwrap().messages[0].id;

    let (report, sent_copy) = f
        .send(Draft {
            subject: "Re: Plan".into(),
            bcc: vec![addr(None, "sam@example.org")],
            attachments: vec![OutgoingAttachment {
                filename: "notes.txt".into(),
                content_type: "text/plain".into(),
                data: b"notes".to_vec(),
            }],
            link: Some(DraftLink::Reply(parent)),
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["bob@example.org", "sam@example.org"]);
    assert_eq!(report.rejected, [] as [crate::model::RejectedRecipient; 0]);
    assert!(report.message_id.ends_with("@example.org"));

    // Transmitted: threading headers, no Bcc.
    let received = f.smtp.messages();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].from, "ada@example.org");
    let sent = MessageParser::new().parse(&received[0].data).unwrap();
    assert_eq!(
        sent.in_reply_to().and_then(|l| l.first()),
        Some("a@example.org")
    );
    assert_eq!(sent.message_id(), Some(report.message_id.as_str()));
    assert_eq!(
        sent.from().unwrap().first().unwrap().name(),
        Some("Ada Lovelace")
    );
    assert!(sent.bcc().is_none());
    assert!(!String::from_utf8_lossy(&received[0].data).contains("sam@example.org"));

    // Sent copy: \Seen, with Bcc, and in the local store in the same conversation.
    let copies = f.sent_messages();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].0, ["\\Seen"]);
    let copy = MessageParser::new().parse(&copies[0].1).unwrap();
    assert_eq!(
        copy.bcc().unwrap().first().unwrap().address(),
        Some("sam@example.org")
    );
    let SentCopy::Saved {
        folder_id,
        message_id: Some(stored),
    } = sent_copy
    else {
        panic!("{sent_copy:?}")
    };
    let sent_folder = f
        .engine
        .list_folders(f.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.id == folder_id)
        .unwrap();
    assert_eq!(sent_folder.role, Some(FolderRole::Sent));
    assert_eq!((sent_folder.total_count, sent_folder.unread_count), (1, 0));
    let summary = f.engine.message(stored).await.unwrap();
    assert_eq!(summary.conversation_id, conversation);
    assert!(summary.has_attachments);
    assert!(f
        .imap
        .with(|s| s.commands.iter().any(|c| c == "APPEND Sent")));

    // The body is cached: opening it does not log in again.
    let logins = f.imap.with(|s| s.logins);
    let body = f.engine.fetch_body(stored).await.unwrap();
    assert_eq!(body.text.as_deref().map(str::trim), Some("Shall we?"));
    assert_eq!(body.attachments[0].filename.as_deref(), Some("notes.txt"));
    assert_eq!(f.imap.with(|s| s.logins), logins);
}

#[tokio::test]
async fn failed_append_is_reported_and_nothing_is_resent() {
    let f = setup().await;
    f.imap.with(|s| s.fail_append = true);
    let (report, sent_copy) = f.send(draft()).await.unwrap();
    let SentCopy::Failed { error } = &sent_copy else {
        panic!("{sent_copy:?}")
    };
    // Client-safe: the command, not the server's text.
    assert_eq!(error.code, crate::error::ErrorCode::ServerRejected);
    assert!(error.message.contains("APPEND"), "{error:?}");
    assert_eq!(report.accepted, ["bob@example.org"]);
    assert_eq!(f.smtp.messages().len(), 1, "sent exactly once");
    assert_eq!(f.sent_messages().len(), 0, "no Sent copy");
}

#[tokio::test]
async fn missing_sent_folder_is_reported() {
    let f = setup().await;
    f.imap.remove_mailbox("Sent");
    // The local folder list still has Sent: the APPEND fails and says so (without
    // repeating the server's text).
    let (_, sent_copy) = f.send(draft()).await.unwrap();
    assert!(
        matches!(&sent_copy, SentCopy::Failed { error }
            if error.message.contains("APPEND") && !error.message.contains("exist")),
        "{sent_copy:?}"
    );
    // Once the folder list is current, there is no Sent folder.
    f.engine.sync_account(f.account.id).await.unwrap();
    let (_, sent_copy) = f.send(draft()).await.unwrap();
    assert_eq!(sent_copy, SentCopy::NoSentFolder);
    assert_eq!(f.smtp.messages().len(), 2);
}

#[tokio::test]
async fn smtp_password_override_and_auth_failure() {
    let f = setup().await;
    let wrong = "wrong-Smtp-Pa55";
    f.engine
        .set_smtp_password(f.account.id, Some(Secret::from(wrong)))
        .await
        .unwrap();
    let err = f
        .engine
        .send_message(f.account.id, draft(), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");
    assert!(!err.to_string().contains(wrong) && !format!("{err:?}").contains(wrong));
    assert_eq!(f.smtp.messages(), [] as [crate::smtp::fake::Received; 0]);
    assert_eq!(f.sent_messages().len(), 0, "no Sent copy");

    // Without the override the IMAP password is used (Mailcow: the same one).
    f.engine
        .set_smtp_password(f.account.id, None)
        .await
        .unwrap();
    f.engine
        .send_message(f.account.id, draft(), None)
        .await
        .unwrap();
    assert_eq!(f.smtp.messages().len(), 1);

    let dump = f
        .engine
        .db_for_tests()
        .call(|s| s.dump_all())
        .await
        .unwrap();
    assert!(!dump.contains(wrong));
    assert!(!dump.contains(&FakeConfig::default().password));
}

#[tokio::test]
async fn refused_recipients_and_invalid_drafts_send_nothing() {
    let f = setup_with(
        FakeSmtpConfig {
            reject: vec![("bob@example.org".into(), "550 5.1.1 unknown user".into())],
            ..FakeSmtpConfig::default()
        },
        TransportSecurity::None,
    )
    .await;
    let err = f
        .engine
        .send_message(f.account.id, draft(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::RecipientsRejected(r) if r[0].code == 550),
        "{err:?}"
    );
    assert_eq!(f.sent_messages().len(), 0, "no Sent copy");

    // Partly refused: sent to the others, the refusal is reported.
    let (report, sent_copy) = f
        .send(Draft {
            cc: vec![addr(None, "carol@example.org")],
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["carol@example.org"]);
    assert_eq!(report.rejected[0].address, "bob@example.org");
    assert!(matches!(sent_copy, SentCopy::Saved { .. }));

    let before = f.smtp.commands().len();
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                subject: "x\r\nBcc: evil@example.org".into(),
                ..draft()
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::InvalidDraft {
                field: "subject",
                ..
            }
        ),
        "{err:?}"
    );
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                link: Some(DraftLink::Reply(crate::model::MessageId(999))),
                ..draft()
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::NotFound {
                what: "message",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(f.smtp.commands().len(), before, "server not contacted");
}

#[tokio::test]
async fn sends_over_starttls() {
    let cert = SMTP_CERT.with(|c| c.server_config.clone());
    let f = setup_with(
        FakeSmtpConfig {
            tls: FakeTls::StartTls(cert),
            ..FakeSmtpConfig::default()
        },
        TransportSecurity::StartTls,
    )
    .await;
    let (_, sent_copy) = f.send(draft()).await.unwrap();
    assert!(matches!(sent_copy, SentCopy::Saved { .. }));
    assert!(f.smtp.messages()[0].over_tls);
}

/// Finding 5: the send outcome does not wait for a sync that holds the account
/// (a hostile IMAP server can stall one); the Sent copy is saved afterwards and
/// its outcome is still reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn send_does_not_wait_for_a_stalled_sync() {
    let f = setup().await;
    let hold = Hold::new("SELECT");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let sync = tokio::spawn({
        let engine = f.engine.clone();
        let id = f.account.id;
        async move { engine.sync_account(id).await }
    });
    hold.reached.notified().await;

    let outcome = tokio::time::timeout(
        Duration::from_secs(30),
        f.engine.send_message(f.account.id, draft(), None),
    )
    .await
    .expect("the SMTP outcome is available while the sync is stalled")
    .unwrap();
    assert_eq!(outcome.report.accepted, ["bob@example.org"]);
    assert_eq!(f.smtp.messages().len(), 1);
    assert_eq!(
        f.sent_messages().len(),
        0,
        "the Sent copy waits for the sync"
    );

    hold.release.notify_one();
    sync.await.unwrap().unwrap();
    let copy = tokio::time::timeout(Duration::from_secs(30), outcome.sent_copy.outcome())
        .await
        .unwrap();
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    assert_eq!(f.sent_messages().len(), 1);
    assert_eq!(f.smtp.messages().len(), 1, "never resent");
}

/// Finding 11: oversized drafts and too many recipients or attachments are
/// refused before any server is contacted.
#[tokio::test]
async fn draft_limits_are_checked_before_sending() {
    let limits = EngineLimits {
        max_recipients: 2,
        max_attachments: 1,
        max_attachment_size: 10,
        max_draft_size: 100,
        ..EngineLimits::default()
    };
    let f = setup_full(FakeSmtpConfig::default(), TransportSecurity::None, limits).await;
    let attachment = |size: usize| OutgoingAttachment {
        filename: "a.bin".into(),
        content_type: "application/octet-stream".into(),
        data: vec![b'a'; size],
    };
    let logins = f.imap.with(|s| s.logins);
    let cases = [
        (
            "recipients",
            Draft {
                cc: vec![addr(None, "c@example.org"), addr(None, "d@example.org")],
                ..draft()
            },
        ),
        (
            "attachments",
            Draft {
                attachments: vec![attachment(1), attachment(1)],
                ..draft()
            },
        ),
        (
            "attachments.data",
            Draft {
                attachments: vec![attachment(11)],
                ..draft()
            },
        ),
        (
            "draft",
            Draft {
                text: "x".repeat(101),
                ..draft()
            },
        ),
    ];
    for (field, d) in cases {
        let err = f
            .engine
            .send_message(f.account.id, d, None)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, Error::InvalidDraft { field: f, .. } if *f == field),
            "{field}: {err:?}"
        );
    }
    assert!(f.smtp.commands().is_empty(), "SMTP server not contacted");
    assert_eq!(f.imap.with(|s| s.logins), logins);
    // Within the limits it is sent.
    let (report, _) = f
        .send(Draft {
            attachments: vec![attachment(10)],
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["bob@example.org"]);
}

#[allow(clippy::unnecessary_wraps)] // matches the `key` parameter
fn key(k: &str) -> Option<IdempotencyKey> {
    Some(IdempotencyKey::new(k).unwrap())
}

#[tokio::test]
async fn an_idempotency_key_sends_once_and_replays_the_outcome() {
    let f = setup().await;
    let first = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap();
    assert!(!first.replayed);
    let first_copy = first.sent_copy.outcome().await;
    assert!(
        matches!(first_copy, SentCopy::Saved { .. }),
        "{first_copy:?}"
    );

    let again = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap();
    assert!(again.replayed);
    assert_eq!(again.report, first.report);
    assert_eq!(again.sent_copy.outcome().await, first_copy);
    assert_eq!(f.smtp.messages().len(), 1, "sent once");
    assert_eq!(f.sent_messages().len(), 1, "one Sent copy");

    // Another key sends again; so does no key.
    f.engine
        .send_message(f.account.id, draft(), key("k-2"))
        .await
        .unwrap();
    f.engine
        .send_message(f.account.id, draft(), None)
        .await
        .unwrap();
    assert_eq!(f.smtp.messages().len(), 3);
}

/// A send that failed before anything went out forgets its key, so a retry with
/// it sends; one whose outcome is unknown never sends again.
#[tokio::test]
async fn failed_and_unknown_sends_and_their_keys() {
    let f = setup().await;
    f.engine
        .set_smtp_password(f.account.id, Some(Secret::from("wrong-Pa55")))
        .await
        .unwrap();
    let err = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");
    f.engine
        .set_smtp_password(f.account.id, None)
        .await
        .unwrap();
    let sent = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap();
    assert!(!sent.replayed);
    assert_eq!(f.smtp.messages().len(), 1);

    let f = setup_with(
        FakeSmtpConfig {
            drop_after_data: true,
            ..FakeSmtpConfig::default()
        },
        TransportSecurity::None,
    )
    .await;
    let err = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SendOutcomeUnknown(_)), "{err:?}");
    let err = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SendOutcomeUnknown(_)), "{err:?}");
    let data = f.smtp.commands().iter().filter(|c| *c == "DATA").count();
    assert_eq!(data, 1, "not resent");
}

/// The caller goes away while the server holds the reply to the message data: the
/// submission is not cut off, and its outcome is recorded under the key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_caller_neither_cancels_nor_loses_the_send() {
    let hold = Hold::new("DATA");
    let f = setup_with(
        FakeSmtpConfig {
            hold_after_data: Some(hold.clone()),
            ..FakeSmtpConfig::default()
        },
        TransportSecurity::None,
    )
    .await;
    let caller = tokio::spawn({
        let engine = f.engine.clone();
        let account = f.account.id;
        async move { engine.send_message(account, draft(), key("k-1")).await }
    });
    hold.reached.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());

    // While it is still being sent, a retry is refused, not sent again.
    let err = f
        .engine
        .send_message(f.account.id, draft(), key("k-1"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Busy(_)), "{err:?}");

    hold.release.notify_one();
    let replay = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match f
                .engine
                .send_message(f.account.id, draft(), key("k-1"))
                .await
            {
                Err(Error::Busy(_)) => tokio::time::sleep(Duration::from_millis(20)).await,
                other => break other,
            }
        }
    })
    .await
    .unwrap()
    .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.report.accepted, ["bob@example.org"]);
    assert_eq!(f.smtp.messages().len(), 1, "sent exactly once");
    // The Sent copy of the original send is saved too.
    tokio::time::timeout(Duration::from_secs(30), async {
        while f.sent_messages().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn plaintext_smtp_is_refused_when_adding_an_account() {
    let imap = FakeServer::start(FakeConfig::default()).await;
    let engine = Engine::with_connector(Connector::for_tests(TlsSource::Platform, true));
    let mut config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", 1, TransportSecurity::None);
    let err = engine
        .add_account(
            config,
            Secret::from(FakeConfig::default().password.as_str()),
        )
        .await
        .unwrap_err();
    assert!(matches!(err.cause(), Error::Insecure(_)), "{err:?}");
}
