//! Tests against a real IMAP (and SMTP) server. Skipped unless these variables are
//! set:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `WEMAILIT_TEST_IMAP_HOST` | Server host name or IP |
//! | `WEMAILIT_TEST_IMAP_PORT` | Port |
//! | `WEMAILIT_TEST_IMAP_USER` | Login name |
//! | `WEMAILIT_TEST_IMAP_PASSWORD` | Password (use a throwaway test account) |
//! | `WEMAILIT_TEST_IMAP_SECURITY` | Optional: `tls` (default), `starttls` or `plain` |
//! | `WEMAILIT_TEST_IMAP_CA_FILE` | Optional: PEM file whose certificates are trusted *instead of* the system store (IMAP and SMTP) |
//!
//! The send test additionally needs:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `WEMAILIT_TEST_SMTP_HOST` | Submission server host name or IP |
//! | `WEMAILIT_TEST_SMTP_PORT` | Port (587 or 465 on Mailcow) |
//! | `WEMAILIT_TEST_SMTP_USER` | Login name; must equal `WEMAILIT_TEST_IMAP_USER` |
//! | `WEMAILIT_TEST_SMTP_PASSWORD` | Password |
//! | `WEMAILIT_TEST_SMTP_SECURITY` | Optional: `starttls` (default; `tls` for port 465) or `plain` |
//! | `WEMAILIT_TEST_SMTP_TO` | Optional: recipient; default the account's own address |
//!
//! `plain` and the CA file work only here, through test-only code paths; the
//! production engine always requires TLS with system-trusted certificates.
//!
//! The read tests only read: they sync, list and fetch bodies with `BODY.PEEK` over
//! `EXAMINE`. They never change flags, delete or move mail. The send test sends one
//! small message (to the account itself unless told otherwise) and appends it to
//! the Sent folder.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::compose::{Draft, OutgoingAttachment};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, Scope};
use crate::imap::session::Connector;
use crate::model::{EmailAddress, FolderRole, Paging, SentCopy};
use crate::secret::Secret;
use crate::smtp::client::SmtpConnector;
use crate::tls::{config_with_roots, TlsSource};

struct Live {
    engine: Scope,
    config: AccountConfig,
    password: Secret,
    /// Set when the `WEMAILIT_TEST_SMTP_*` variables are.
    smtp_password: Option<Secret>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn security(name: &str, default: TransportSecurity) -> TransportSecurity {
    match var(name).as_deref() {
        None => default,
        Some("tls") => TransportSecurity::Tls,
        Some("starttls") => TransportSecurity::StartTls,
        Some("plain") => TransportSecurity::None,
        Some(other) => panic!("unknown {name} {other:?}"),
    }
}

fn live() -> Option<Live> {
    let host = var("WEMAILIT_TEST_IMAP_HOST")?;
    let port: u16 = var("WEMAILIT_TEST_IMAP_PORT")?
        .parse()
        .expect("WEMAILIT_TEST_IMAP_PORT must be a port number");
    let user = var("WEMAILIT_TEST_IMAP_USER")?;
    let password = Secret::new(var("WEMAILIT_TEST_IMAP_PASSWORD")?);
    let imap_security = security("WEMAILIT_TEST_IMAP_SECURITY", TransportSecurity::Tls);
    let tls = match var("WEMAILIT_TEST_IMAP_CA_FILE") {
        Some(path) => {
            let roots: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&path)
                .expect("readable CA file")
                .collect::<Result<_, _>>()
                .expect("valid PEM certificates");
            TlsSource::Fixed(config_with_roots(roots).expect("usable CA certificates"))
        }
        None => TlsSource::Platform,
    };
    let connector = Connector::for_tests(tls.clone(), imap_security == TransportSecurity::None);
    let email = if user.contains('@') {
        user.clone()
    } else {
        "live-test@example.invalid".to_owned()
    };
    let mut config = AccountConfig::mailcow("Live Test", email, host.clone());
    config.username = Some(user.clone());
    config.imap = ServerEndpoint::new(host, port, imap_security);

    let mut smtp_password = None;
    let mut smtp_plain = false;
    if let (Some(host), Some(port), Some(smtp_user), Some(pass)) = (
        var("WEMAILIT_TEST_SMTP_HOST"),
        var("WEMAILIT_TEST_SMTP_PORT"),
        var("WEMAILIT_TEST_SMTP_USER"),
        var("WEMAILIT_TEST_SMTP_PASSWORD"),
    ) {
        assert_eq!(
            smtp_user, user,
            "WEMAILIT_TEST_SMTP_USER must equal WEMAILIT_TEST_IMAP_USER (one login per account)"
        );
        let port: u16 = port
            .parse()
            .expect("WEMAILIT_TEST_SMTP_PORT must be a port number");
        let default = if port == 465 {
            TransportSecurity::Tls
        } else {
            TransportSecurity::StartTls
        };
        let smtp_security = security("WEMAILIT_TEST_SMTP_SECURITY", default);
        smtp_plain = smtp_security == TransportSecurity::None;
        config.smtp = ServerEndpoint::new(host, port, smtp_security);
        smtp_password = Some(Secret::new(pass));
    }
    Some(Live {
        engine: Engine::with_connectors(connector, SmtpConnector::for_tests(tls, smtp_plain)),
        config,
        password,
        smtp_password,
    })
}

#[tokio::test]
async fn live_send_and_save_to_sent() {
    let Some(live) = live().filter(|l| l.smtp_password.is_some()) else {
        eprintln!("skipped: WEMAILIT_TEST_IMAP_* / WEMAILIT_TEST_SMTP_* not set");
        return;
    };
    let account = live
        .engine
        .add_account(live.config.clone(), live.password.clone())
        .await
        .expect("login");
    live.engine
        .set_smtp_password(account.id, live.smtp_password.clone())
        .await
        .unwrap();
    let to = var("WEMAILIT_TEST_SMTP_TO").unwrap_or_else(|| live.config.email.clone());
    let stamp = crate::compose::ComposeEnv::now().unwrap().unique;
    let outcome = live
        .engine
        .send_message(
            account.id,
            Draft {
                to: vec![EmailAddress {
                    name: Some("Live Test Empfänger".into()),
                    address: to.clone(),
                }],
                subject: format!("WeMailIt live test – Grüße {}", &stamp[..8]),
                text: "This is an automated WeMailIt send test.\n.\nSchöne Grüße\n".into(),
                html: Some("<p>Automated WeMailIt send test. <b>Schöne Grüße</b></p>".into()),
                attachments: vec![OutgoingAttachment {
                    filename: "prüfung.txt".into(),
                    content_type: "text/plain".into(),
                    data: b"attachment content\n".to_vec(),
                }],
                ..Draft::default()
            },
            None,
        )
        .await
        .expect("send");
    let report = outcome.report;
    let sent_copy = outcome.sent_copy.outcome().await;
    eprintln!(
        "send: accepted={} rejected={:?} sent_copy={:?}",
        report.accepted.len(),
        report.rejected,
        sent_copy
    );
    assert_eq!(report.accepted, [to]);
    assert!(
        !matches!(sent_copy, SentCopy::Failed { .. }),
        "{sent_copy:?}"
    );
    if let SentCopy::Saved {
        message_id: Some(id),
        ..
    } = sent_copy
    {
        let summary = live.engine.message(id).await.unwrap();
        assert!(summary.flags.seen);
        let body = live.engine.fetch_body(id).await.unwrap();
        assert_eq!(body.attachments[0].filename.as_deref(), Some("prüfung.txt"));
    }
}

#[tokio::test]
async fn live_sync_list_and_fetch() {
    let Some(live) = live() else {
        eprintln!("skipped: WEMAILIT_TEST_IMAP_* not set");
        return;
    };
    let account = live
        .engine
        .add_account(live.config.clone(), live.password.clone())
        .await
        .expect("login");
    let report = live.engine.sync_account(account.id).await.expect("sync");
    assert!(
        report.failed.is_empty(),
        "failed folders: {:?}",
        report.failed
    );

    let folders = live.engine.list_folders(account.id).await.unwrap();
    let inbox = folders
        .iter()
        .find(|f| f.role == Some(FolderRole::Inbox))
        .expect("an INBOX");
    eprintln!(
        "folders: {:?}",
        folders
            .iter()
            .map(|f| (f.name.as_str(), f.role, f.total_count))
            .collect::<Vec<_>>()
    );

    let page = live
        .engine
        .list_conversations(inbox.id, Paging::first(20))
        .await
        .unwrap();
    assert!(page.total >= u32::try_from(page.items.len()).unwrap());
    // Message details are printed only on request: the account may hold real mail.
    let verbose = std::env::var("WEMAILIT_TEST_IMAP_VERBOSE").is_ok_and(|v| v == "1");
    for (i, summary) in page.items.iter().enumerate() {
        let conversation = live.engine.conversation(summary.id).await.unwrap();
        // Fetch bodies of the first few conversations only.
        if i < 5 {
            let body = live
                .engine
                .fetch_body(conversation.messages[0].id)
                .await
                .expect("body");
            assert!(body.text.is_some() || body.html.is_some() || !body.attachments.is_empty());
            if verbose {
                eprintln!(
                    "body: text={:?} html={} attachments={:?}",
                    body.text.as_deref().map(str::trim),
                    body.html.is_some(),
                    body.attachments
                        .iter()
                        .map(|a| (a.filename.as_deref(), a.content_type.as_str(), a.size))
                        .collect::<Vec<_>>()
                );
            }
        }
        if verbose {
            eprintln!(
                "conversation: subject={:?} messages={} unread={} attachments={} snippet={:?}",
                summary.subject,
                summary.message_count,
                summary.unread_count,
                summary.has_attachments,
                summary.snippet
            );
        }
    }

    // An immediate second sync finds nothing new (unless mail arrived meanwhile).
    let again = live.engine.sync_folder(inbox.id).await.expect("resync");
    eprintln!("second sync: {again:?}");
    assert!(!again.uidvalidity_reset);
    assert_eq!(again.removed, 0);
}
