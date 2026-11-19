//! Engine tests against the in-process fake IMAP server ([`crate::imap::fake`]).

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::Engine;
use crate::error::Error;
use crate::imap::fake::{FakeConfig, FakeServer, FakeTls, Spec, TestCert};
use crate::imap::session::Connector;
use crate::imap::tls::{config_with_roots, TlsSource};
use crate::model::{Account, Folder, FolderRole, Paging, SyncStrategy};
use crate::secret::Secret;

struct Fixture {
    server: FakeServer,
    engine: Engine,
    account: Account,
}

fn account_config(port: u16, security: TransportSecurity, host: &str) -> AccountConfig {
    let mut config = AccountConfig::mailcow("Ada", "ada@example.org", host);
    config.imap = ServerEndpoint::new(host, port, security);
    config
}

async fn setup(config: FakeConfig) -> Fixture {
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    let engine = Engine::with_connector(Connector::for_tests(TlsSource::Platform, true));
    let account = engine
        .add_account(
            account_config(server.port, TransportSecurity::None, "127.0.0.1"),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap();
    Fixture {
        server,
        engine,
        account,
    }
}

impl Fixture {
    async fn folders(&self) -> Vec<Folder> {
        self.engine.list_folders(self.account.id).await.unwrap()
    }

    async fn folder(&self, name: &str) -> Folder {
        self.folders()
            .await
            .into_iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("no folder {name}"))
    }

    async fn subjects(&self, name: &str) -> Vec<String> {
        let folder = self.folder(name).await;
        self.engine
            .list_conversations(folder.id, Paging::first(100))
            .await
            .unwrap()
            .items
            .into_iter()
            .map(|c| c.subject.unwrap_or_default())
            .collect()
    }

    fn commands(&self) -> Vec<String> {
        self.server.with(|s| s.commands.clone())
    }

    fn clear_commands(&self) {
        self.server.with(|s| s.commands.clear());
    }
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
        &Spec::new("d@example.org", "=?UTF-8?Q?Gr=C3=BC=C3=9Fe?=")
            .with_attachment()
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

#[tokio::test]
async fn initial_sync_builds_folders_conversations_and_threads() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let new: u32 = report.folders.iter().map(|r| r.new_messages).sum();
    assert_eq!(new, 4);

    let folders = f.folders().await;
    let names: Vec<_> = folders.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names[0], "INBOX");
    let role = |n: &str| folders.iter().find(|x| x.name == n).unwrap().role;
    assert_eq!(role("INBOX"), Some(FolderRole::Inbox));
    assert_eq!(role("Sent"), Some(FolderRole::Sent));
    assert_eq!(role("Trash"), Some(FolderRole::Trash));
    assert_eq!(role("Entwürfe"), Some(FolderRole::Drafts));
    assert_eq!(role("Archive"), None, "SPECIAL-USE given, no name guessing");
    assert!(
        !folders
            .iter()
            .find(|x| x.name == "Projects")
            .unwrap()
            .selectable
    );

    let inbox = f.folder("INBOX").await;
    assert_eq!((inbox.total_count, inbox.unread_count), (3, 2));
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    assert_eq!(page.total, 2);
    let thread = &page.items[0];
    assert_eq!(thread.subject.as_deref(), Some("Plan"));
    assert_eq!(thread.message_count, 3, "includes the reply in Sent");
    assert_eq!(thread.snippet.as_deref(), Some("Body of c@example.org"));
    let other = &page.items[1];
    assert_eq!(other.subject.as_deref(), Some("Grüße"));
    assert!(other.has_attachments);
    assert_eq!(other.unread_count, 0);

    let conversation = f.engine.conversation(thread.id).await.unwrap();
    let ids: Vec<_> = conversation
        .messages
        .iter()
        .map(|m| m.message_id_header.clone().unwrap())
        .collect();
    assert_eq!(ids, ["a@example.org", "b@example.org", "c@example.org"]);
    let reply = &conversation.messages[2];
    assert_eq!(reply.references, ["a@example.org", "b@example.org"]);
    assert_eq!(reply.in_reply_to, ["b@example.org"]);
    assert_eq!(reply.from[0].address, "bob@example.org");
    assert_eq!(reply.date, Some(1_717_412_400));
}

#[tokio::test]
async fn qresync_incremental_sync_handles_new_flags_and_expunge() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;

    // Nothing changed: no flag fetch at all.
    f.clear_commands();
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.strategy, SyncStrategy::Qresync);
    assert_eq!(
        (report.new_messages, report.flag_updates, report.removed),
        (0, 0, 0)
    );
    assert!(
        !f.commands().iter().any(|c| c.starts_with("UID FETCH")),
        "{:?}",
        f.commands()
    );

    f.server.set_flags("INBOX", 1, &["\\Seen", "\\Flagged"]);
    f.server.expunge("INBOX", 3);
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    f.clear_commands();
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.strategy, SyncStrategy::Qresync);
    assert_eq!(
        (report.new_messages, report.flag_updates, report.removed),
        (1, 1, 1)
    );
    assert!(f
        .commands()
        .iter()
        .any(|c| c.contains("CHANGEDSINCE") && c.contains("VANISHED")));
    assert!(
        !f.commands().iter().any(|c| c == "UID SEARCH UID 1:3"),
        "no UID list check needed: {:?}",
        f.commands()
    );

    let inbox = f.folder("INBOX").await;
    assert_eq!((inbox.total_count, inbox.unread_count), (3, 2));
    let subjects = f.subjects("INBOX").await;
    assert!(subjects.contains(&"New".to_owned()));
    assert!(!subjects.contains(&"Grüße".to_owned()));
}

#[tokio::test]
async fn condstore_without_qresync_detects_expunge_by_count() {
    let f = setup(FakeConfig {
        qresync: false,
        ..FakeConfig::default()
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;

    f.server.set_flags("INBOX", 2, &["\\Seen"]);
    f.server.expunge("INBOX", 1);
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.strategy, SyncStrategy::Condstore);
    assert_eq!(
        (report.new_messages, report.flag_updates, report.removed),
        (0, 1, 1)
    );
    let inbox = f.folder("INBOX").await;
    assert_eq!((inbox.total_count, inbox.unread_count), (2, 0));
}

#[tokio::test]
async fn server_without_condstore_uses_full_flag_sync() {
    let f = setup(FakeConfig {
        condstore: false,
        qresync: false,
        special_use: false,
        ..FakeConfig::default()
    })
    .await;
    seed(&f.server);
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(report
        .folders
        .iter()
        .all(|r| r.strategy == SyncStrategy::Full));
    // Without SPECIAL-USE, roles come from names.
    let folders = f.folders().await;
    let role = |n: &str| folders.iter().find(|x| x.name == n).unwrap().role;
    assert_eq!(role("Sent"), Some(FolderRole::Sent));
    assert_eq!(role("Archive"), Some(FolderRole::Archive));
    assert_eq!(role("Entwürfe"), Some(FolderRole::Drafts));
    assert!(!f
        .commands()
        .iter()
        .any(|c| c.contains("CONDSTORE") || c.contains("CHANGEDSINCE") || c.starts_with("ENABLE")));

    let inbox = f.folder("INBOX").await;
    f.server.set_flags("INBOX", 1, &["\\Seen", "$Forwarded"]);
    f.server.expunge("INBOX", 2);
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.strategy, SyncStrategy::Full);
    assert_eq!(
        (report.new_messages, report.flag_updates, report.removed),
        (1, 1, 1)
    );
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let plan = page
        .items
        .iter()
        .find(|c| c.subject.as_deref() == Some("Plan"))
        .unwrap();
    let conv = f.engine.conversation(plan.id).await.unwrap();
    let first = conv
        .messages
        .iter()
        .find(|m| m.message_id_header.as_deref() == Some("a@example.org"))
        .unwrap();
    assert!(first.flags.seen);
    assert_eq!(first.flags.keywords, ["$Forwarded"]);
}

#[tokio::test]
async fn uidvalidity_change_resyncs_folder() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    f.server.expunge("INBOX", 1);
    f.server.reset_uidvalidity("INBOX");
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert!(report.uidvalidity_reset);
    assert_eq!(report.removed, 3);
    assert_eq!(report.new_messages, 2);
    let inbox = f.folder("INBOX").await;
    assert_eq!(inbox.total_count, 2);
    // Threads survive through the copy in Sent and are rebuilt.
    let sent = f.folder("Sent").await;
    let page = f
        .engine
        .list_conversations(sent.id, Paging::first(10))
        .await
        .unwrap();
    assert_eq!(page.items[0].message_count, 2);
}

#[tokio::test]
async fn unsolicited_expunge_triggers_uid_check() {
    let f = setup(FakeConfig {
        qresync: false,
        ..FakeConfig::default()
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    // The message count matches, but the server reports a sequence-number EXPUNGE
    // during the flag fetch. It cannot be mapped to a UID, so the UID list must be
    // checked.
    f.server.set_flags("INBOX", 1, &["\\Seen"]);
    f.server
        .with(|s| s.inject.push(("UID FETCH".into(), "* 2 EXPUNGE".into())));
    f.clear_commands();
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!((report.flag_updates, report.removed), (1, 0));
    assert!(
        f.commands().iter().any(|c| c == "UID SEARCH UID 1:3"),
        "{:?}",
        f.commands()
    );
    // Without the EXPUNGE there is no UID list check.
    f.server.set_flags("INBOX", 1, &[]);
    f.clear_commands();
    f.engine.sync_folder(inbox.id).await.unwrap();
    assert!(!f
        .commands()
        .iter()
        .any(|c| c.starts_with("UID SEARCH UID 1:")));
}

#[tokio::test]
async fn unparseable_fetch_fails_the_sync_without_losing_messages() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    f.server.with(|s| {
        s.inject
            .push(("UID FETCH".into(), "* 4 FETCH (UID 4 GARBAGE (".into()));
    });
    let err = f.engine.sync_folder(inbox.id).await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    // The next sync still fetches the message: UIDNEXT was not advanced.
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 1);
    assert!(f.subjects("INBOX").await.contains(&"New".to_owned()));
}

#[tokio::test]
async fn folders_removed_on_server_are_removed_locally() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.remove_mailbox("Sent");
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(report.removed_folders, 1);
    assert!(!f.folders().await.iter().any(|x| x.name == "Sent"));
    let inbox = f.folder("INBOX").await;
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    assert_eq!(page.items[0].message_count, 2);
}

#[tokio::test]
async fn fetch_body_downloads_once_and_parses_attachments() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let with_attachment = page.items.iter().find(|c| c.has_attachments).unwrap();
    let message = f
        .engine
        .conversation(with_attachment.id)
        .await
        .unwrap()
        .messages[0]
        .id;
    let logins = f.server.with(|s| s.logins);
    let body = f.engine.fetch_body(message).await.unwrap();
    assert_eq!(
        body.text.as_deref().map(str::trim),
        Some("Body of d@example.org")
    );
    assert_eq!(body.attachments.len(), 1);
    assert_eq!(body.attachments[0].filename.as_deref(), Some("a.pdf"));
    assert!(f.commands().iter().any(|c| c.starts_with("EXAMINE")));
    assert_eq!(f.server.with(|s| s.logins), logins + 1);
    // Second call is served from the cache.
    let again = f.engine.fetch_body(message).await.unwrap();
    assert_eq!(again, body);
    assert_eq!(f.server.with(|s| s.logins), logins + 1);
    // \Seen was not set by fetching.
    let summary = f.engine.message(message).await.unwrap();
    assert!(summary.flags.seen, "message d was already seen");
    let unread = f.folder("INBOX").await.unread_count;
    assert_eq!(unread, 2);
}

#[tokio::test]
async fn wrong_password_fails_without_leaking_it() {
    let server = FakeServer::start(FakeConfig::default()).await;
    let engine = Engine::with_connector(Connector::for_tests(TlsSource::Platform, true));
    let wrong = "wrong-Pa55word-xyz";
    let err = engine
        .add_account(
            account_config(server.port, TransportSecurity::None, "127.0.0.1"),
            Secret::from(wrong),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");
    assert!(!err.to_string().contains(wrong));
    assert!(!format!("{err:?}").contains(wrong));
    assert_eq!(
        engine.accounts().await.unwrap(),
        Vec::<crate::model::Account>::new()
    );
}

#[tokio::test]
async fn passwords_never_reach_the_store_or_debug_output() {
    let config = FakeConfig::default();
    let password = config.password.clone();
    let f = setup(config).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let dump = f.engine_dump().await;
    assert!(dump.contains("ada@example.org"), "dump works");
    assert!(!dump.contains(&password));
    assert!(!format!("{:?}", f.engine).contains(&password));
    assert!(!format!("{:?}", f.account).contains(&password));
    let commands = f.commands().join("\n");
    assert!(commands.contains("AUTHENTICATE"));
}

impl Fixture {
    async fn engine_dump(&self) -> String {
        self.engine
            .db_for_tests()
            .call(|s| s.dump_all())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn login_with_literal_password_and_no_auth_plain() {
    let f = setup(FakeConfig {
        auth_plain: false,
        password: "pässwörd \"quoted\"".into(),
        ..FakeConfig::default()
    })
    .await;
    assert!(f.commands().contains(&"LOGIN".to_owned()));
    f.engine.sync_account(f.account.id).await.unwrap();
}

#[tokio::test]
async fn set_password_and_remove_account() {
    let f = setup(FakeConfig::default()).await;
    f.engine
        .set_password(f.account.id, Secret::from("changed"))
        .await
        .unwrap();
    let err = f.engine.sync_account(f.account.id).await.unwrap_err();
    assert!(matches!(err, Error::AuthenticationFailed(_)), "{err:?}");
    f.engine.remove_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.accounts().await.unwrap(), Vec::<Account>::new());
    assert!(matches!(
        f.engine.remove_account(f.account.id).await,
        Err(Error::NotFound { .. })
    ));
}

// ------------------------------------------------------------------- TLS paths

fn tls_engine(cert: &TestCert) -> Engine {
    let config = config_with_roots(vec![cert.cert.clone()]).unwrap();
    Engine::with_connector(Connector::for_tests(TlsSource::Fixed(config), false))
}

#[tokio::test]
async fn implicit_tls_verifies_certificate() {
    let cert = TestCert::new(&["localhost", "127.0.0.1"]);
    let config = FakeConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeConfig::default()
    };
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    server.add("INBOX", &Spec::new("a@example.org", "Over TLS"));
    let engine = tls_engine(&cert);
    let account = engine
        .add_account(
            account_config(server.port, TransportSecurity::Tls, "127.0.0.1"),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap();
    let report = engine.sync_account(account.id).await.unwrap();
    assert_eq!(
        report.folders.iter().map(|r| r.new_messages).sum::<u32>(),
        1
    );

    // A certificate for another name is rejected.
    let other = TestCert::new(&["mail.other.example"]);
    let server = FakeServer::start(FakeConfig {
        tls: FakeTls::Implicit(other.server_config.clone()),
        ..FakeConfig::default()
    })
    .await;
    let err = tls_engine(&other)
        .add_account(
            account_config(server.port, TransportSecurity::Tls, "127.0.0.1"),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "{err:?}");

    // An untrusted certificate is rejected.
    let err = tls_engine(&TestCert::new(&["127.0.0.1"]))
        .add_account(
            account_config(
                FakeServer::start(FakeConfig {
                    tls: FakeTls::Implicit(cert.server_config.clone()),
                    ..FakeConfig::default()
                })
                .await
                .port,
                TransportSecurity::Tls,
                "127.0.0.1",
            ),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Tls(_)), "{err:?}");
}

#[tokio::test]
async fn starttls_upgrades_and_refuses_servers_without_it() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let config = FakeConfig {
        tls: FakeTls::StartTls(cert.server_config.clone()),
        ..FakeConfig::default()
    };
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    let engine = tls_engine(&cert);
    engine
        .add_account(
            account_config(server.port, TransportSecurity::StartTls, "127.0.0.1"),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap();
    let commands = server.with(|s| s.commands.clone());
    let starttls = commands.iter().position(|c| c == "STARTTLS").unwrap();
    let auth = commands.iter().position(|c| c == "AUTHENTICATE").unwrap();
    assert!(starttls < auth, "{commands:?}");
    // Capabilities were asked again after the upgrade.
    assert!(commands[starttls + 1..].iter().any(|c| c == "CAPABILITY"));

    // A plain server that does not offer STARTTLS: refuse, never send credentials.
    let plain = FakeServer::start(FakeConfig::default()).await;
    let err = engine
        .add_account(
            account_config(plain.port, TransportSecurity::StartTls, "127.0.0.1"),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Insecure(_)), "{err:?}");
    assert_eq!(plain.with(|s| s.logins), 0);
    assert!(!plain
        .with(|s| s.commands.clone())
        .iter()
        .any(|c| c == "AUTHENTICATE" || c == "LOGIN"));
}

#[tokio::test]
async fn plaintext_is_refused_without_the_test_switch() {
    let server = FakeServer::start(FakeConfig::default()).await;
    let engine = Engine::with_connector(Connector::for_tests(TlsSource::Platform, false));
    let err = engine
        .add_account(
            account_config(server.port, TransportSecurity::None, "127.0.0.1"),
            Secret::from("x"),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Insecure(_)), "{err:?}");
    assert!(server.with(|s| s.commands.is_empty()));
}
