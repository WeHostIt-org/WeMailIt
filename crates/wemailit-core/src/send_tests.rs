//! Engine tests for sending: the fake SMTP server ([`crate::smtp::fake`]) for
//! submission and the fake IMAP server ([`crate::imap::fake`]) for the Sent copy.

use mail_parser::MessageParser;

use crate::compose::ForwardProblem::{self, Duplicate, NotFound, TooLarge};
use crate::compose::{Draft, DraftLink, OutgoingAttachment};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use std::time::Duration;

use crate::engine::{Engine, EngineLimits, IdempotencyKey, Scope};
use crate::error::Error;
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, Hold, PermanentFlags, Spec, TestCert};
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

    /// Sends, waits for the Sent copy, then for the copy's IMAP session to
    /// end (the mark on the original runs in it after the copy's outcome).
    async fn send_settled(&self, draft: Draft) -> crate::Result<(SendReport, SentCopy)> {
        let logouts = |f: &Self| {
            f.imap
                .with(|s| s.commands.iter().filter(|c| *c == "LOGOUT").count())
        };
        let before = logouts(self);
        let sent = self.send(draft).await?;
        tokio::time::timeout(Duration::from_secs(30), async {
            while logouts(self) <= before {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the Sent copy's session ends");
        Ok(sent)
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

// ------------------------------------------------- marks and forwarded files

/// The first message in the Inbox, after a sync.
async fn inbox_message(f: &Fixture) -> crate::model::MessageId {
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
    f.engine.conversation(conversation).await.unwrap().messages[0].id
}

/// A message with an inline `cid:` image (index 0) and a PDF file (index 1).
const WITH_FILES: &str = "From: a@example.org\r\n\
To: ada@example.org\r\n\
Subject: Report\r\n\
Message-ID: <orig@example.org>\r\n\
Date: Mon, 1 Jan 2024 10:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: multipart/related; boundary=\"b2\"\r\n\
\r\n\
--b2\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>See <img src=\"cid:logo@x\"></p>\r\n\
--b2\r\n\
Content-Type: image/png\r\n\
Content-ID: <logo@x>\r\n\
Content-Disposition: inline\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--b2--\r\n\
--b1\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQKJSVFT0YK\r\n\
--b1--\r\n";

#[tokio::test]
async fn a_reply_marks_the_original_answered_on_the_server_and_here() {
    let f = setup().await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);

    let (_, copy) = f
        .send_settled(Draft {
            link: Some(DraftLink::Reply(parent)),
            ..draft()
        })
        .await
        .unwrap();
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    let flags = f.imap.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|x| x == "\\Answered"), "{flags:?}");
    let stored = f.engine.message(parent).await.unwrap();
    assert!(stored.flags.answered);
    assert!(!stored.flags.forwarded());
    let page = f
        .engine
        .list_conversations(stored.folder_id, Paging::first(10))
        .await
        .unwrap();
    assert!(page.items[0].answered && !page.items[0].forwarded);

    // Already marked: a second reply stores nothing.
    let uid_stores = |f: &Fixture| {
        f.imap.with(|s| {
            s.commands
                .iter()
                .filter(|c| c.starts_with("UID STORE"))
                .count()
        })
    };
    let before = uid_stores(&f);
    f.send_settled(Draft {
        link: Some(DraftLink::Reply(parent)),
        ..draft()
    })
    .await
    .unwrap();
    assert_eq!(uid_stores(&f), before);
}

#[tokio::test]
async fn a_forward_marks_the_original_forwarded_only_where_keywords_are_allowed() {
    let f = setup().await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let original = inbox_message(&f).await;
    f.send_settled(Draft {
        link: Some(DraftLink::Forward(original)),
        ..draft()
    })
    .await
    .unwrap();
    let flags = f.imap.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|x| x == "$Forwarded"), "{flags:?}");
    assert!(!flags.iter().any(|x| x == "\\Answered"), "{flags:?}");
    let stored = f.engine.message(original).await.unwrap();
    assert!(stored.flags.forwarded() && !stored.flags.answered);
    let page = f
        .engine
        .list_conversations(stored.folder_id, Paging::first(10))
        .await
        .unwrap();
    assert!(page.items[0].forwarded);

    // A folder without keywords: skipped quietly, the send is not affected.
    let f = setup().await;
    f.imap
        .with(|s| s.permanent_flags = PermanentFlags::NoKeywords);
    let uid = f.imap.add("INBOX", &Spec::new("b@example.org", "Plan"));
    let original = inbox_message(&f).await;
    let (report, copy) = f
        .send_settled(Draft {
            link: Some(DraftLink::Forward(original)),
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["bob@example.org"]);
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    assert_eq!(f.imap.flags("INBOX", uid).unwrap(), Vec::<String>::new());
    assert!(!f.engine.message(original).await.unwrap().flags.forwarded());
}

/// A refused mark never fails the send or the Sent copy.
#[tokio::test]
async fn a_refused_mark_is_only_logged() {
    let f = setup().await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    f.imap.with(|s| {
        s.fail
            .push(("UID STORE".into(), "NO [NOPERM] Permission denied".into()));
    });
    let (report, copy) = f
        .send_settled(Draft {
            link: Some(DraftLink::Reply(parent)),
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["bob@example.org"]);
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    assert_eq!(f.imap.flags("INBOX", uid).unwrap(), Vec::<String>::new());
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);
}

/// Flags another program set are read at sync.
#[tokio::test]
async fn marks_set_elsewhere_are_read_at_sync() {
    let f = setup().await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let id = inbox_message(&f).await;
    f.imap
        .set_flags("INBOX", uid, &["\\Answered", "$forwarded"]);
    f.engine.sync_account(f.account.id).await.unwrap();
    let stored = f.engine.message(id).await.unwrap();
    assert!(stored.flags.answered && stored.flags.forwarded());
    let page = f
        .engine
        .list_conversations(stored.folder_id, Paging::first(10))
        .await
        .unwrap();
    assert!(page.items[0].answered && page.items[0].forwarded);
}

#[tokio::test]
async fn a_forward_sends_the_named_files_of_the_original() {
    let f = setup().await;
    f.imap.add_raw("INBOX", WITH_FILES.as_bytes());
    let original = inbox_message(&f).await;
    let body = f.engine.fetch_body(original).await.unwrap();
    let pdf = body
        .attachments
        .iter()
        .find(|a| a.filename.as_deref() == Some("report.pdf"))
        .unwrap()
        .index;
    let image = body
        .attachments
        .iter()
        .find(|a| a.content_id.is_some())
        .unwrap();
    assert!(image.inline && !crate::compose::forwardable(image));

    let (report, _) = f
        .send(Draft {
            subject: "Fwd: Report".into(),
            link: Some(DraftLink::Forward(original)),
            forward_attachments: vec![pdf],
            attachments: vec![OutgoingAttachment {
                filename: "mine.txt".into(),
                content_type: "text/plain".into(),
                data: b"mine".to_vec(),
            }],
            ..draft()
        })
        .await
        .unwrap();
    assert_eq!(report.accepted, ["bob@example.org"]);
    let received = f.smtp.messages();
    let sent = MessageParser::new().parse(&received[0].data).unwrap();
    let names: Vec<_> = sent
        .attachments()
        .filter_map(|a| a.attachment_name())
        .collect();
    assert_eq!(names, ["mine.txt", "report.pdf"]);
    let file = sent
        .attachments()
        .find(|a| a.attachment_name() == Some("report.pdf"))
        .unwrap();
    assert_eq!(&*file.decoded(), b"%PDF-1.4\n%%EOF\n");
    assert!(!String::from_utf8_lossy(&received[0].data).contains("logo@x"));
}

/// Bad references are refused before anything is sent: an index the original
/// does not have, an inline `cid:` part, a duplicate, files without a forward,
/// too many files, and files over the size limit.
#[tokio::test]
async fn bad_forwarded_files_send_nothing() {
    let limits = EngineLimits {
        max_attachments: 2,
        max_attachment_size: 10,
        ..EngineLimits::default()
    };
    let f = setup_full(FakeSmtpConfig::default(), TransportSecurity::None, limits).await;
    f.imap.add_raw("INBOX", WITH_FILES.as_bytes());
    let original = inbox_message(&f).await;
    let body = f.engine.fetch_body(original).await.unwrap();
    let pdf = body
        .attachments
        .iter()
        .find(|a| a.filename.as_deref() == Some("report.pdf"))
        .unwrap()
        .index;
    let image = body
        .attachments
        .iter()
        .find(|a| a.content_id.is_some())
        .unwrap()
        .index;
    let forward = Some(DraftLink::Forward(original));
    let one = || OutgoingAttachment {
        filename: "a.txt".into(),
        content_type: "text/plain".into(),
        data: b"a".to_vec(),
    };
    // By place in the list; empty: an `InvalidDraft` of that field.
    let refused = |problems: &[(usize, ForwardProblem)]| problems.to_vec();
    let cases = [
        (refused(&[(0, NotFound)]), "", forward, vec![99], vec![]),
        (
            refused(&[(0, NotFound)]),
            "",
            forward,
            vec![u32::MAX],
            vec![],
        ),
        (refused(&[(0, NotFound)]), "", forward, vec![image], vec![]),
        (
            refused(&[(1, Duplicate)]),
            "",
            forward,
            vec![pdf, pdf],
            vec![],
        ),
        // Every bad entry at once, from one look at the original.
        (
            refused(&[(0, NotFound), (1, NotFound)]),
            "",
            forward,
            vec![99, image],
            vec![],
        ),
        (
            vec![],
            "forward_attachments",
            Some(DraftLink::Reply(original)),
            vec![pdf],
            vec![],
        ),
        (vec![], "forward_attachments", None, vec![pdf], vec![]),
        (
            vec![],
            "attachments",
            forward,
            vec![pdf],
            vec![one(), one()],
        ),
        (
            vec![],
            "attachments",
            forward,
            (0..100_000).collect(),
            vec![],
        ),
        // The PDF is 15 bytes, over the limit of 10.
        (refused(&[(0, TooLarge)]), "", forward, vec![pdf], vec![]),
    ];
    for case in cases {
        expect_refused(&f, case).await;
    }
    assert!(f.smtp.commands().is_empty(), "SMTP server not contacted");
}

/// One case of [`bad_forwarded_files_send_nothing`]: `(problems, field, link,
/// forward_attachments, attachments)`.
type RefusedCase = (
    Vec<(usize, ForwardProblem)>,
    &'static str,
    Option<DraftLink>,
    Vec<u32>,
    Vec<OutgoingAttachment>,
);

/// Sends `case`'s draft and checks it is refused with `problems`, or (when
/// `problems` is empty) as an `InvalidDraft` of `field`.
async fn expect_refused(f: &Fixture, case: RefusedCase) {
    let (problems, field, link, forward_attachments, attachments) = case;
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                link,
                forward_attachments: forward_attachments.clone(),
                attachments,
                ..draft()
            },
            None,
        )
        .await
        .unwrap_err();
    let shown = &forward_attachments[..forward_attachments.len().min(3)];
    if problems.is_empty() {
        assert!(
            matches!(&err, Error::InvalidDraft { field: f, .. } if *f == field),
            "{field} {shown:?}: {err:?}"
        );
    } else {
        assert!(
            matches!(&err, Error::ForwardRefused(p) if *p == problems),
            "{problems:?} {shown:?}: {err:?}"
        );
    }
}

/// Finding L1: the files must fit into what the draft leaves of the size
/// limit; the extraction stops at the first one that does not.
#[tokio::test]
async fn forwarded_files_over_the_size_limit_send_nothing() {
    let limits = EngineLimits {
        // Subject and text are 15 bytes, the PDF 15: 30 in all.
        max_draft_size: 29,
        ..EngineLimits::default()
    };
    let f = setup_full(FakeSmtpConfig::default(), TransportSecurity::None, limits).await;
    f.imap.add_raw("INBOX", WITH_FILES.as_bytes());
    let original = inbox_message(&f).await;
    let err = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                link: Some(DraftLink::Forward(original)),
                forward_attachments: vec![1],
                ..draft()
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::InvalidDraft { field: "draft", .. }),
        "{err:?}"
    );
    let client = crate::error::MailError::from_internal(&err, false);
    assert_eq!(client.code, crate::error::ErrorCode::TooLarge);
    assert!(f.smtp.commands().is_empty(), "SMTP server not contacted");
}

/// The engine's refusal reaches the client with the places, which both
/// front-ends answer with the shared wording.
#[test]
fn forward_refusals_keep_their_places() {
    use crate::compose::forward_refusal;
    use crate::error::{ErrorCode, MailError};
    let err = Error::ForwardRefused(vec![
        (1, ForwardProblem::NotFound),
        (2, ForwardProblem::TooLarge),
    ]);
    let client = MailError::from_internal(&err, false);
    assert_eq!(client.code, ErrorCode::InvalidInput);
    assert_eq!(client.field, Some("forward_attachments"));
    let answer = forward_refusal(&client.forward, 10).unwrap();
    assert!(!answer.too_large, "a missing file is answered first");
    assert_eq!(answer.fields.len(), 1);
    assert_eq!(answer.fields[0].field, "forwardAttachments[1]");
    assert_eq!(answer.fields[0].code, "not_found");

    let err = Error::ForwardRefused(vec![(0, ForwardProblem::TooLarge)]);
    let client = MailError::from_internal(&err, false);
    assert_eq!(client.code, ErrorCode::TooLarge);
    let answer = forward_refusal(&client.forward, 10).unwrap();
    assert!(answer.too_large);
    assert_eq!(answer.fields[0].field, "forwardAttachments[0]");
    assert_eq!(
        answer.fields[0].message,
        "Each file can be at most 10 bytes."
    );
    assert_eq!(forward_refusal(&[], 10), None);
}

#[test]
fn the_shared_check_of_forwarded_files() {
    use crate::compose::check_forward_attachments;
    use crate::model::Attachment;
    let file = |index, size, inline, cid: Option<&str>| Attachment {
        index,
        filename: Some("x".into()),
        content_type: "application/pdf".into(),
        size,
        inline,
        content_id: cid.map(str::to_owned),
    };
    let available = [
        file(0, 5, true, Some("img@x")),
        file(1, 5, false, None),
        file(2, 50, false, None),
        // Inline without a Content-ID is a file like any other.
        file(3, 4, true, None),
    ];
    let (problems, total) = check_forward_attachments(&available, &[1, 3, 1, 0, 2, 7], 10);
    assert_eq!(
        problems,
        [
            (2, ForwardProblem::Duplicate),
            (3, ForwardProblem::NotFound),
            (4, ForwardProblem::TooLarge),
            (5, ForwardProblem::NotFound),
        ]
    );
    assert_eq!(total, 9);
    assert_eq!(check_forward_attachments(&available, &[], 10), (vec![], 0));
}

#[test]
fn forwarded_file_names_and_types_are_cleaned() {
    use crate::compose::{forwarded_content_type, forwarded_filename};
    let pdf = "application/pdf";
    assert_eq!(forwarded_filename(Some("a/b\\c.pdf"), pdf), "a_b_c.pdf");
    assert_eq!(
        forwarded_filename(Some(" x\r\nBcc: e@x.y "), pdf),
        "x__Bcc_ e@x.y"
    );
    assert_eq!(forwarded_filename(Some("\u{7}"), pdf), "attachment");
    assert_eq!(forwarded_filename(None, pdf), "attachment");
    assert_eq!(
        forwarded_filename(Some(&"ÃƒÂ©".repeat(300)), pdf)
            .chars()
            .count(),
        crate::file_name::MAX_FILENAME_CHARS
    );
    // Finding L7: direction and other invisible formatting characters go, as
    // in a name offered for saving.
    for (raw, clean) in [
        ("invoice\u{202E}fdp.exe", "invoice_fdp.exe"),
        ("a\u{2066}b\u{2069}.pdf", "a_b_.pdf"),
        ("x\u{200E}\u{200F}\u{200B}y.pdf", "x___y.pdf"),
        ("\u{202A}\u{202B}\u{202C}\u{202D}", "attachment"),
    ] {
        assert_eq!(forwarded_filename(Some(raw), pdf), clean, "{raw:?}");
    }
    // Finding L6: a forwarded message keeps opening as one.
    let eml = "message/rfc822";
    assert_eq!(forwarded_filename(Some("Note"), eml), "Note.eml");
    assert_eq!(forwarded_filename(Some("Note.EML"), eml), "Note.EML");
    assert_eq!(forwarded_filename(None, eml), "attachment.eml");
    for container in [
        "message/rfc822",
        "Message/Partial",
        "message/global",
        "multipart/mixed",
        "MULTIPART/alternative",
    ] {
        assert_eq!(
            forwarded_content_type(container),
            "application/octet-stream",
            "{container}"
        );
    }
    assert_eq!(forwarded_content_type("Application/PDF"), "application/pdf");
    assert_eq!(
        forwarded_content_type("text/plain; charset=x"),
        "application/octet-stream"
    );
    assert_eq!(
        forwarded_content_type("a/b\r\nX: y"),
        "application/octet-stream"
    );
}

/// A message with a forwarded message (index 0) and a photo sent inline
/// without a `Content-ID`, as some phones do (index 1).
const WITH_NESTED: &str = "From: a@example.org\r\n\
To: ada@example.org\r\n\
Subject: Nested\r\n\
Message-ID: <nested@example.org>\r\n\
Date: Mon, 1 Jan 2024 10:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain\r\n\
\r\n\
See attached.\r\n\
--b1\r\n\
Content-Type: message/rfc822\r\n\
\r\n\
From: c@example.org\r\n\
Subject: Inner\r\n\
Content-Type: text/plain\r\n\
\r\n\
Inner body.\r\n\
--b1\r\n\
Content-Type: multipart/related; boundary=\"b2\"\r\n\
\r\n\
--b2\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>A photo.</p>\r\n\
--b2\r\n\
Content-Type: image/png; name=\"photo.png\"\r\n\
Content-Disposition: inline\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--b2--\r\n\
--b1--\r\n";

/// Findings L6 and L7: a forwarded message part goes out as an opaque
/// `.eml` file (never `message/rfc822` in base64), an inline part without a
/// `Content-ID` can be forwarded, and an uploaded file's name loses its
/// direction characters and its container type.
#[tokio::test]
async fn forwarded_messages_go_out_as_opaque_files() {
    let f = setup().await;
    f.imap.add_raw("INBOX", WITH_NESTED.as_bytes());
    let original = inbox_message(&f).await;
    let body = f.engine.fetch_body(original).await.unwrap();
    let nested = body
        .attachments
        .iter()
        .find(|a| a.content_type == "message/rfc822")
        .unwrap_or_else(|| panic!("{:?}", body.attachments));
    let photo = body
        .attachments
        .iter()
        .find(|a| a.content_type == "image/png")
        .unwrap_or_else(|| panic!("{:?}", body.attachments));
    assert!(photo.inline && photo.content_id.is_none());
    assert!(crate::compose::forwardable(photo));

    f.send(Draft {
        link: Some(DraftLink::Forward(original)),
        forward_attachments: vec![nested.index, photo.index],
        attachments: vec![OutgoingAttachment {
            filename: "notes\u{202E}fdp.exe".into(),
            content_type: "multipart/mixed".into(),
            data: b"--x--".to_vec(),
        }],
        ..draft()
    })
    .await
    .unwrap();
    let received = f.smtp.messages();
    let raw = String::from_utf8_lossy(&received[0].data).to_string();
    assert!(!raw.contains("message/rfc822"), "{raw}");
    assert!(!raw.contains("multipart/mixed; name"), "{raw}");
    assert!(!raw.contains('\u{202E}'), "{raw}");
    let sent = MessageParser::new().parse(&received[0].data).unwrap();
    let files: Vec<(String, String)> = sent
        .attachments()
        .map(|a| {
            let ct = a.content_type().unwrap();
            (
                a.attachment_name().unwrap_or_default().to_owned(),
                format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or_default()),
            )
        })
        .collect();
    assert_eq!(
        files,
        [
            (
                "notesfdp.exe".to_owned(),
                "application/octet-stream".to_owned()
            ),
            (
                "attachment.eml".to_owned(),
                "application/octet-stream".to_owned()
            ),
            ("photo.png".to_owned(), "image/png".to_owned()),
        ]
    );
    let eml = sent
        .attachments()
        .find(|a| a.attachment_name() == Some("attachment.eml"))
        .unwrap();
    assert!(
        String::from_utf8_lossy(&eml.decoded()).contains("Inner body."),
        "the forwarded message is sent byte for byte"
    );
}

/// Waits until `f`'s IMAP server has seen a command starting with `prefix`.
async fn command_seen(f: &Fixture, prefix: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !f
            .imap
            .with(|s| s.commands.iter().any(|c| c.starts_with(prefix)))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {prefix}"));
}

/// Finding L4: the Sent copy's outcome is decided before the mark starts; a
/// mark that stalls runs out of its own time and changes neither the copy's
/// outcome nor the send.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_mark_changes_neither_the_copy_nor_the_send() {
    let limits = EngineLimits {
        flag_action_timeout: Duration::from_millis(300),
        ..EngineLimits::default()
    };
    let f = setup_full(FakeSmtpConfig::default(), TransportSecurity::None, limits).await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    let hold = Hold::new("UID STORE");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let outcome = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                link: Some(DraftLink::Reply(parent)),
                ..draft()
            },
            key("stall-1"),
        )
        .await
        .unwrap();
    assert_eq!(outcome.report.accepted, ["bob@example.org"]);
    let copy = tokio::time::timeout(Duration::from_secs(30), outcome.sent_copy.outcome())
        .await
        .expect("the copy's outcome does not wait for the mark");
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    hold.reached.notified().await;
    // The mark's own time runs out while the server holds the store.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);
    hold.release.notify_one();
    // The recorded outcome is still the saved copy; nothing was resent.
    let again = f
        .engine
        .send_message(
            f.account.id,
            Draft {
                link: Some(DraftLink::Reply(parent)),
                ..draft()
            },
            key("stall-1"),
        )
        .await
        .unwrap();
    assert!(again.replayed);
    assert_eq!(again.sent_copy.outcome().await, copy);
    assert_eq!(f.smtp.messages().len(), 1);
    assert_eq!(f.sent_messages().len(), 1);
    let _ = uid;
}

/// The cases the mark skips: a folder whose UIDVALIDITY changed, a read-only
/// folder, a folder that does not keep `\Answered`, and (finding L5) an
/// original that is not in the account of the session.
#[tokio::test]
async fn the_mark_skips_what_it_must_not_change() {
    let stores = |f: &Fixture| {
        f.imap.with(|s| {
            s.commands
                .iter()
                .filter(|c| c.starts_with("UID STORE"))
                .count()
        })
    };
    let reply = |id| Draft {
        link: Some(DraftLink::Reply(id)),
        ..draft()
    };

    // UIDVALIDITY changed: refused (only logged), nothing stored.
    let f = setup().await;
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    f.imap.with(|s| {
        s.mailboxes
            .iter_mut()
            .find(|m| m.name == "INBOX")
            .unwrap()
            .uidvalidity += 1;
    });
    let (_, copy) = f.send_settled(reply(parent)).await.unwrap();
    assert!(matches!(copy, SentCopy::Saved { .. }), "{copy:?}");
    assert_eq!(stores(&f), 0);
    assert_eq!(f.imap.flags("INBOX", uid).unwrap(), Vec::<String>::new());
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);

    // Read-only folder.
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    f.imap.with(|s| s.read_only.push("INBOX".into()));
    f.send_settled(reply(parent)).await.unwrap();
    assert_eq!(stores(&f), 0);
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);

    // PERMANENTFLAGS without `\Answered`.
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    f.imap
        .with(|s| s.permanent_flags = PermanentFlags::NoAnswered);
    f.send_settled(reply(parent)).await.unwrap();
    assert_eq!(stores(&f), 0);

    // An original of another account than the session's: nothing selected,
    // nothing stored.
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    let selects = f.imap.with(|s| {
        s.commands
            .iter()
            .filter(|c| c.starts_with("SELECT"))
            .count()
    });
    f.engine
        .mark_original_for_tests(
            &f.account,
            crate::model::AccountId(f.account.id.0 + 1000),
            DraftLink::Reply(parent),
        )
        .await
        .unwrap();
    assert_eq!(stores(&f), 0);
    assert_eq!(
        f.imap.with(|s| s
            .commands
            .iter()
            .filter(|c| c.starts_with("SELECT"))
            .count()),
        selects
    );
    // The same call as the right account marks it.
    f.engine
        .mark_original_for_tests(&f.account, f.account.id, DraftLink::Reply(parent))
        .await
        .unwrap();
    assert!(f.engine.message(parent).await.unwrap().flags.answered);
}

/// RFC 3501 section 7.1: a server that sends no `PERMANENTFLAGS` allows every
/// flag, `$Forwarded` too.
#[tokio::test]
async fn a_server_without_permanentflags_gets_the_forward_mark() {
    let f = setup().await;
    f.imap.with(|s| s.permanent_flags = PermanentFlags::Missing);
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let original = inbox_message(&f).await;
    f.send_settled(Draft {
        link: Some(DraftLink::Forward(original)),
        ..draft()
    })
    .await
    .unwrap();
    let flags = f.imap.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|x| x == "$Forwarded"), "{flags:?}");
    assert!(f.engine.message(original).await.unwrap().flags.forwarded());
}

/// A server that answers the store without the new flags: the mark is kept
/// locally only for a message that is still there, on top of its flags as
/// they are now; and the change marker moves, so other windows see it.
#[tokio::test]
async fn the_mark_without_reported_flags_checks_the_message_is_still_there() {
    let f = setup().await;
    f.imap.with(|s| s.silent_store = true);
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    let marker = f.engine.change_marker_of(&[f.account.id]);
    f.send_settled(Draft {
        link: Some(DraftLink::Reply(parent)),
        ..draft()
    })
    .await
    .unwrap();
    let server = f.imap.flags("INBOX", uid).unwrap();
    assert!(server.iter().any(|x| x == "\\Answered"), "{server:?}");
    let stored = f.engine.message(parent).await.unwrap();
    assert!(stored.flags.answered);
    assert!(!stored.flags.seen, "the other flags as stored");
    assert_ne!(f.engine.change_marker_of(&[f.account.id]), marker);

    // Gone on the server before the mark: nothing is written locally.
    let f = setup().await;
    f.imap.with(|s| s.silent_store = true);
    let uid = f.imap.add("INBOX", &Spec::new("a@example.org", "Plan"));
    let parent = inbox_message(&f).await;
    f.imap.expunge("INBOX", uid);
    let marker = f.engine.change_marker_of(&[f.account.id]);
    f.send_settled(Draft {
        link: Some(DraftLink::Reply(parent)),
        ..draft()
    })
    .await
    .unwrap();
    command_seen(&f, "UID STORE").await;
    assert!(!f.engine.message(parent).await.unwrap().flags.answered);
    assert_eq!(f.engine.change_marker_of(&[f.account.id]), marker);
}

/// Finding M1: whether a key is recorded, without sending or changing
/// anything: unknown before, recorded after a send, forgotten again after a
/// send that sent nothing.
#[tokio::test]
async fn a_recorded_key_is_known_without_sending() {
    let f = setup().await;
    let k = || IdempotencyKey::new("known-1").unwrap();
    assert!(!f.engine.send_key_recorded(f.account.id, k()).await.unwrap());
    f.send_settled(draft()).await.unwrap();
    assert!(!f.engine.send_key_recorded(f.account.id, k()).await.unwrap());
    f.engine
        .send_message(f.account.id, draft(), Some(k()))
        .await
        .unwrap();
    assert!(f.engine.send_key_recorded(f.account.id, k()).await.unwrap());
    assert_eq!(f.smtp.messages().len(), 2, "asking sent nothing");

    // Refused before anything went out: the key is forgotten.
    f.engine
        .set_smtp_password(f.account.id, Some(Secret::from("wrong-Pa55")))
        .await
        .unwrap();
    let other = || IdempotencyKey::new("known-2").unwrap();
    f.engine
        .send_message(f.account.id, draft(), Some(other()))
        .await
        .unwrap_err();
    assert!(!f
        .engine
        .send_key_recorded(f.account.id, other())
        .await
        .unwrap());
    let unknown = crate::model::AccountId(f.account.id.0 + 1000);
    assert!(matches!(
        f.engine.send_key_recorded(unknown, k()).await,
        Err(Error::NotFound { .. })
    ));
}
