//! Tests against a real IMAP server. Skipped unless these variables are set:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `WEMAILIT_TEST_IMAP_HOST` | Server host name or IP |
//! | `WEMAILIT_TEST_IMAP_PORT` | Port |
//! | `WEMAILIT_TEST_IMAP_USER` | Login name |
//! | `WEMAILIT_TEST_IMAP_PASSWORD` | Password (use a throwaway test account) |
//! | `WEMAILIT_TEST_IMAP_SECURITY` | Optional: `tls` (default), `starttls` or `plain` |
//! | `WEMAILIT_TEST_IMAP_CA_FILE` | Optional: PEM file whose certificates are trusted *instead of* the system store |
//!
//! `plain` and the CA file work only here, through test-only code paths; the
//! production engine always requires TLS with system-trusted certificates.
//!
//! The tests only read: they sync, list and fetch bodies with `BODY.PEEK` over
//! `EXAMINE`. They never change flags, delete or move mail.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::Engine;
use crate::imap::session::Connector;
use crate::imap::tls::{config_with_roots, TlsSource};
use crate::model::{FolderRole, Paging};
use crate::secret::Secret;

struct Live {
    engine: Engine,
    config: AccountConfig,
    password: Secret,
}

fn live() -> Option<Live> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let host = var("WEMAILIT_TEST_IMAP_HOST")?;
    let port: u16 = var("WEMAILIT_TEST_IMAP_PORT")?
        .parse()
        .expect("WEMAILIT_TEST_IMAP_PORT must be a port number");
    let user = var("WEMAILIT_TEST_IMAP_USER")?;
    let password = Secret::new(var("WEMAILIT_TEST_IMAP_PASSWORD")?);
    let security = match var("WEMAILIT_TEST_IMAP_SECURITY").as_deref() {
        None | Some("tls") => TransportSecurity::Tls,
        Some("starttls") => TransportSecurity::StartTls,
        Some("plain") => TransportSecurity::None,
        Some(other) => panic!("unknown WEMAILIT_TEST_IMAP_SECURITY {other:?}"),
    };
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
    let connector = Connector::for_tests(tls, security == TransportSecurity::None);
    let email = if user.contains('@') {
        user.clone()
    } else {
        "live-test@example.invalid".to_owned()
    };
    let mut config = AccountConfig::mailcow("Live Test", email, host.clone());
    config.username = Some(user);
    config.imap = ServerEndpoint::new(host, port, security);
    Some(Live {
        engine: Engine::with_connector(connector),
        config,
        password,
    })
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
