//! Engine tests for the account operations a host's account screens use: the
//! sending (SMTP) sign-in check, removing one saved password, changing an
//! account's servers, and the recorded sync outcome. Against the fake IMAP and
//! SMTP servers ([`crate::imap::fake`], [`crate::smtp::fake`]); host names go
//! through a fixed test resolver to 127.0.0.1.

use std::sync::Arc;
use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, MailServer, Scope, ServerUpdate, VerifyFailureKind};
use crate::error::ErrorCode;
use crate::imap::fake::{FakeConfig, FakeServer, Spec};
use crate::imap::session::Connector;
use crate::model::{Account, FolderRole, SyncOutcome};
use crate::net::{ConnectPolicy, Dialer, FixedDns, Resolver};
use crate::secret::{Secret, SecretKey, SecretKind};
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;

const USER: &str = "ada@example.org";
const PASSWORD: &str = "correct \"horse\" battery\\staple";

struct Fixture {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    dns: Arc<FixedDns>,
    engine: Scope,
    account: Account,
}

fn local() -> std::net::IpAddr {
    std::net::IpAddr::from([127, 0, 0, 1])
}

fn plain(host: &str, port: u16) -> ServerEndpoint {
    ServerEndpoint::new(host, port, TransportSecurity::None)
}

async fn setup_with(smtp: FakeSmtpConfig) -> Fixture {
    let imap = FakeServer::start(FakeConfig::default()).await;
    let smtp = FakeSmtpServer::start(smtp).await;
    let dns = FixedDns::new();
    dns.set("imap.example.org", &[local()]);
    dns.set("imap2.example.org", &[local()]);
    dns.set("smtp.example.org", &[local()]);
    let dialer = Dialer::with_resolver(ConnectPolicy::desktop(), Resolver::Fixed(dns.clone()));
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true).with_dialer(dialer.clone()),
        SmtpConnector::for_tests(TlsSource::Platform, true).with_dialer(dialer),
        EngineLimits {
            account_checks_per_owner: 100,
            ..EngineLimits::default()
        },
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", USER, "imap.example.org");
    config.imap = plain("imap.example.org", imap.port);
    config.smtp = plain("smtp.example.org", smtp.port);
    let account = engine
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    Fixture {
        imap,
        smtp,
        dns,
        engine,
        account,
    }
}

async fn setup() -> Fixture {
    setup_with(FakeSmtpConfig::default()).await
}

impl Fixture {
    fn key(&self, kind: SecretKind) -> SecretKey {
        SecretKey::new(self.engine.owner().clone(), self.account.id, kind)
    }

    fn saved(&self, kind: SecretKind) -> Option<String> {
        self.engine
            .secrets_for_tests()
            .get(&self.key(kind))
            .unwrap()
            .map(|s| s.expose().to_owned())
    }

    async fn message_count(&self) -> usize {
        let mut n = 0;
        for f in self.engine.list_folders(self.account.id).await.unwrap() {
            n += self
                .engine
                .list_conversations(f.id, crate::model::Paging::first(100))
                .await
                .unwrap()
                .items
                .len();
        }
        n
    }

    async fn update(&self, imap: ServerEndpoint, smtp: ServerEndpoint) -> ServerUpdate {
        self.engine
            .update_servers(self.account.id, imap, smtp, Duration::from_secs(10))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn the_sending_check_signs_in_without_sending() {
    let f = setup().await;
    let smtp = plain("smtp.example.org", f.smtp.port);
    let engine = &f.engine;
    engine
        .verify_smtp_login_within(&smtp, USER, &Secret::from(PASSWORD), None)
        .await
        .unwrap();
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
    let commands = f.smtp.commands();
    assert!(
        !commands
            .iter()
            .any(|c| c.starts_with("MAIL") || c.starts_with("RCPT")),
        "{commands:?}"
    );
    assert!(
        commands.iter().any(|c| c.starts_with("QUIT")),
        "{commands:?}"
    );

    // A wrong password is a clear refusal (535).
    let failure = engine
        .verify_smtp_login_within(&smtp, USER, &Secret::from("wrong"), None)
        .await
        .unwrap_err();
    assert_eq!(failure.kind, VerifyFailureKind::Rejected);
    assert_eq!(failure.error.code, ErrorCode::AuthenticationFailed);
    assert!(!failure.error.message.contains("wrong"));

    // An empty password is refused before anything is contacted.
    let connections = f.smtp.with(|s| s.connections);
    let failure = engine
        .verify_smtp_login_within(&smtp, USER, &Secret::from(""), None)
        .await
        .unwrap_err();
    assert_eq!(failure.kind, VerifyFailureKind::BeforeCredentials);
    assert_eq!(f.smtp.with(|s| s.connections), connections);

    // Nothing listening: before the password was sent.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let failure = engine
        .verify_smtp_login_within(
            &plain("smtp.example.org", closed),
            USER,
            &Secret::from(PASSWORD),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.kind, VerifyFailureKind::BeforeCredentials);
    assert_eq!(failure.error.code, ErrorCode::ConnectionFailed);
}

#[tokio::test]
async fn a_temporary_sending_refusal_is_not_a_rejected_password() {
    let f = setup_with(FakeSmtpConfig {
        auth_reply: Some("454 4.7.0 Temporary authentication failure".into()),
        ..FakeSmtpConfig::default()
    })
    .await;
    let failure = f
        .engine
        .verify_smtp_login_within(
            &plain("smtp.example.org", f.smtp.port),
            USER,
            &Secret::from(PASSWORD),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.kind, VerifyFailureKind::Unavailable);
    assert_eq!(failure.error.code, ErrorCode::ServerRejected);
}

#[tokio::test]
async fn one_saved_password_can_be_removed_alone() {
    let f = setup().await;
    let id = f.account.id;
    f.engine
        .set_smtp_password(id, Some(Secret::from("sending")))
        .await
        .unwrap();

    f.engine
        .remove_password(id, SecretKind::ImapPassword)
        .await
        .unwrap();
    assert_eq!(f.saved(SecretKind::ImapPassword), None);
    assert_eq!(
        f.saved(SecretKind::SmtpPassword).as_deref(),
        Some("sending")
    );
    // Removing it again is not an error; the account is still there.
    f.engine
        .remove_password(id, SecretKind::ImapPassword)
        .await
        .unwrap();
    assert_eq!(f.engine.accounts().await.unwrap().len(), 1);

    // Without it a sync fails as "password needed" without contacting the server.
    let logins = f.imap.with(|s| s.logins);
    let connections = f.imap.with(|s| s.connections);
    let err = f.engine.sync_account(id).await.unwrap_err();
    assert_eq!(
        f.engine.client_error(&err).code,
        ErrorCode::AuthenticationFailed
    );
    assert_eq!(f.imap.with(|s| s.logins), logins);
    assert_eq!(f.imap.with(|s| s.connections), connections);

    f.engine
        .remove_password(id, SecretKind::SmtpPassword)
        .await
        .unwrap();
    assert_eq!(f.saved(SecretKind::SmtpPassword), None);
    // A new password makes it work again.
    f.engine
        .set_password(id, Secret::from(PASSWORD))
        .await
        .unwrap();
    f.engine.sync_account(id).await.unwrap();
}

#[tokio::test]
async fn the_sync_outcome_is_kept_with_the_account() {
    let f = setup().await;
    let id = f.account.id;
    assert_eq!(f.engine.sync_outcome(id).await.unwrap(), None);
    f.engine
        .record_sync_outcome(id, SyncOutcome::PasswordNeeded)
        .await
        .unwrap();
    let recorded = f.engine.sync_outcome(id).await.unwrap().unwrap();
    assert_eq!(recorded.outcome, SyncOutcome::PasswordNeeded);
    assert!(recorded.at > 0);
    f.engine
        .record_sync_outcome(id, SyncOutcome::Connected)
        .await
        .unwrap();
    assert_eq!(
        f.engine.sync_outcome(id).await.unwrap().unwrap().outcome,
        SyncOutcome::Connected
    );
    f.engine.remove_account(id).await.unwrap();
    let err = f
        .engine
        .record_sync_outcome(id, SyncOutcome::Connected)
        .await
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::NotFound);
}

#[test]
fn the_sync_outcome_survives_reopening_the_store() {
    use crate::owner::OwnerId;
    use crate::store::Store;
    let dir = std::env::temp_dir().join(format!(
        "wemailit-outcome-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mail.db");
    let owner = OwnerId::local();
    let config = AccountConfig::mailcow("Ada", USER, "mail.example.org");
    let id = {
        let mut store = Store::open(&path).unwrap();
        let id = store.insert_account(&owner, &config, 10).unwrap().unwrap();
        assert!(store
            .set_sync_outcome(&owner, id, SyncOutcome::PasswordNeeded)
            .unwrap());
        // Another owner cannot record or read it.
        let other = OwnerId::new("user:bob").unwrap();
        assert!(!store
            .set_sync_outcome(&other, id, SyncOutcome::Connected)
            .unwrap());
        assert_eq!(store.sync_outcome(&other, id).unwrap(), None);
        id
    };
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.sync_outcome(&owner, id).unwrap().map(|r| r.outcome),
        Some(SyncOutcome::PasswordNeeded)
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn changing_the_port_or_the_sending_server_keeps_the_mail() {
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("bob@example.org", "Hello"));
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.message_count().await, 1);

    // The same IMAP host name (in another case), the same server: mail kept.
    let update = f
        .update(
            plain("IMAP.example.org", f.imap.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::Saved {
        account,
        mail_removed,
    } = update
    else {
        panic!("{update:?}")
    };
    assert!(!mail_removed);
    assert_eq!(account.config.imap.host, "IMAP.example.org");
    assert_eq!(f.message_count().await, 1);
    assert!(f.smtp.messages().is_empty(), "nothing was sent");
    let stored = &f.engine.accounts().await.unwrap()[0];
    assert_eq!(stored.config.imap.host, "IMAP.example.org");
    // The account keeps its passwords.
    assert_eq!(f.saved(SecretKind::ImapPassword).as_deref(), Some(PASSWORD));
}

#[tokio::test]
async fn a_new_incoming_server_replaces_the_mail_only_after_both_checks() {
    let f = setup().await;
    f.imap.add("INBOX", &Spec::new("bob@example.org", "Hello"));
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.message_count().await, 1);
    let before = f.engine.accounts().await.unwrap();

    // The new server refuses the saved password: nothing changes.
    let other = FakeServer::start(FakeConfig {
        password: "another".into(),
        ..FakeConfig::default()
    })
    .await;
    let update = f
        .update(
            plain("imap2.example.org", other.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::CheckFailed(failure) = update else {
        panic!("{update:?}")
    };
    assert_eq!(failure.server, MailServer::Imap);
    assert_eq!(failure.failure.kind, VerifyFailureKind::Rejected);
    assert_eq!(f.engine.accounts().await.unwrap(), before);
    assert_eq!(f.message_count().await, 1);
    assert_eq!(f.saved(SecretKind::ImapPassword).as_deref(), Some(PASSWORD));

    // The sending server refuses: nothing changes either.
    let refusing = FakeSmtpServer::start(FakeSmtpConfig {
        password: "another".into(),
        ..FakeSmtpConfig::default()
    })
    .await;
    let second = FakeServer::start(FakeConfig::default()).await;
    let update = f
        .update(
            plain("imap2.example.org", second.port),
            plain("smtp.example.org", refusing.port),
        )
        .await;
    let ServerUpdate::CheckFailed(failure) = update else {
        panic!("{update:?}")
    };
    assert_eq!(failure.server, MailServer::Smtp);
    assert_eq!(failure.failure.kind, VerifyFailureKind::Rejected);
    assert_eq!(f.engine.accounts().await.unwrap(), before);
    assert_eq!(f.message_count().await, 1);
    assert_eq!(refusing.messages().len(), 0, "nothing was sent");

    // Both work: the mail is removed and the new folder list stored.
    let update = f
        .update(
            plain("imap2.example.org", second.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::Saved { mail_removed, .. } = update else {
        panic!("{update:?}")
    };
    assert!(mail_removed);
    assert_eq!(f.message_count().await, 0);
    let folders = f.engine.list_folders(f.account.id).await.unwrap();
    assert!(folders.iter().any(|x| x.role == Some(FolderRole::Inbox)));
    assert!(folders.iter().all(|x| x.last_synced_at.is_none()));
    // Nothing on the old server changed; the next sync downloads from the new one.
    assert_eq!(
        f.imap.with(|s| s
            .mailboxes
            .iter()
            .find(|m| m.name == "INBOX")
            .map_or(0, |m| m.messages.len())),
        1
    );
    second.add(
        "INBOX",
        &Spec::new("carol@example.org", "From the new server"),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.message_count().await, 1);
    let _ = &f.dns;
}

#[tokio::test]
async fn server_settings_are_validated_before_anything_is_contacted() {
    let f = setup().await;
    let connections = f.imap.with(|s| s.connections);
    let err = f
        .engine
        .update_servers(
            f.account.id,
            plain("", f.imap.port),
            plain("smtp.example.org", f.smtp.port),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::InvalidInput);
    assert_eq!(f.imap.with(|s| s.connections), connections);

    // Without a saved password the check fails as a refused password, without
    // contacting the server.
    f.engine
        .remove_password(f.account.id, SecretKind::ImapPassword)
        .await
        .unwrap();
    let update = f
        .update(
            plain("imap.example.org", f.imap.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::CheckFailed(failure) = update else {
        panic!("{update:?}")
    };
    assert_eq!(failure.server, MailServer::Imap);
    assert_eq!(failure.failure.error.code, ErrorCode::AuthenticationFailed);
    assert_eq!(f.imap.with(|s| s.connections), connections);
}

/// A sync that is still running after both checks is waited for at most the
/// check's time limit (not the sync timeout), then the change fails as busy
/// and nothing is saved.
#[tokio::test]
async fn server_settings_wait_for_a_running_sync_only_as_long_as_a_check() {
    let f = setup().await;
    f.engine.sync_account(f.account.id).await.unwrap();
    // The next sync stalls at its folder list; the check's own LIST is not held.
    let hold = crate::imap::fake::Hold::new("LIST");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let sync = tokio::spawn(async move { engine.sync_account(account).await });
    hold.reached.notified().await;

    let limit = Duration::from_secs(2);
    let started = std::time::Instant::now();
    let update = f.engine.update_servers(
        f.account.id,
        plain("imap.example.org", f.imap.port),
        plain("smtp.example.org", f.smtp.port),
        limit,
    );
    // Without the bound this would wait for the sync timeout (minutes).
    let err = tokio::time::timeout(Duration::from_secs(60), update)
        .await
        .expect("the change waits at most the check's time limit for the sync")
        .unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::Busy, "{err:?}");
    assert!(started.elapsed() >= limit, "{:?}", started.elapsed());

    hold.release.notify_one();
    sync.await.unwrap().unwrap();
    // Once the sync is done the same change goes through.
    let update = f
        .update(
            plain("imap.example.org", f.imap.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    assert!(matches!(update, ServerUpdate::Saved { .. }), "{update:?}");
}

/// A new IMAP host resets the account's own filter server to the default
/// (the new IMAP host): the saved password must not keep going to a filter
/// host chosen for the old server. The same host (in another case) keeps it.
#[tokio::test]
async fn a_new_incoming_host_resets_the_filter_server() {
    let f = setup().await;
    f.dns.set("sieve.example.org", &[local()]);
    let custom = crate::config::FilterServer::new("sieve.example.org", 4190);
    f.engine
        .set_filter_server(f.account.id, Some(custom.clone()))
        .await
        .unwrap();
    let update = f
        .update(
            plain("IMAP.example.org", f.imap.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::Saved { account, .. } = update else {
        panic!("{update:?}")
    };
    assert_eq!(account.config.filters, Some(custom));

    let second = FakeServer::start(FakeConfig::default()).await;
    let update = f
        .update(
            plain("imap2.example.org", second.port),
            plain("smtp.example.org", f.smtp.port),
        )
        .await;
    let ServerUpdate::Saved {
        account,
        mail_removed,
    } = update
    else {
        panic!("{update:?}")
    };
    assert!(mail_removed);
    assert_eq!(account.config.filters, None);
    let stored = &f.engine.accounts().await.unwrap()[0];
    assert_eq!(stored.config.filters, None);
    assert_eq!(stored.config.filter_server().0.host, "imap2.example.org");
}

/// A filter server set while Server Settings checks the servers is kept: the
/// change of servers is written onto the account as stored then, not onto
/// the older copy it started from.
#[tokio::test]
async fn a_filter_server_set_during_a_server_check_is_kept() {
    let f = setup().await;
    f.dns.set("sieve.example.org", &[local()]);
    let hold = crate::imap::fake::Hold::new("LIST");
    f.imap.with(|s| s.hold = Some(hold.clone()));
    let engine = f.engine.clone();
    let account = f.account.id;
    let (imap_port, smtp_port) = (f.imap.port, f.smtp.port);
    let update = tokio::spawn(async move {
        engine
            .update_servers(
                account,
                plain("imap.example.org", imap_port),
                plain("smtp.example.org", smtp_port),
                Duration::from_secs(10),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), hold.reached.notified())
        .await
        .expect("the check reached the folder list");
    let custom = crate::config::FilterServer::new("sieve.example.org", 4190);
    f.engine
        .set_filter_server(account, Some(custom.clone()))
        .await
        .unwrap();
    hold.release.notify_one();
    let update = update.await.unwrap().unwrap();
    let ServerUpdate::Saved { account: saved, .. } = update else {
        panic!("{update:?}")
    };
    assert_eq!(saved.config.filters, Some(custom.clone()));
    assert_eq!(
        f.engine.accounts().await.unwrap()[0].config.filters,
        Some(custom)
    );
}

/// A secret store whose first IMAP password write says it started and then
/// waits until it is let go: the moment between an account being stored and
/// its password being stored, held open.
/// With `fail`, that write then fails.
#[derive(Debug)]
struct HeldSecrets {
    store: crate::secret::MemorySecretStore,
    started: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    fail: bool,
}

impl crate::secret::SecretStore for HeldSecrets {
    fn get(&self, key: &SecretKey) -> crate::error::Result<Option<Secret>> {
        self.store.get(key)
    }

    fn set(&self, key: &SecretKey, secret: Secret) -> crate::error::Result<()> {
        let started = self.started.lock().unwrap().take();
        if let Some(started) = started {
            started.send(()).unwrap();
            // Bounded, so a test that never lets go fails instead of hanging.
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30))
                .unwrap();
            if self.fail {
                return Err(crate::error::Error::Internal(
                    "the secret store failed".into(),
                ));
            }
        }
        self.store.set(key, secret)
    }

    fn delete(&self, key: &SecretKey) -> crate::error::Result<()> {
        self.store.delete(key)
    }

    fn delete_account(
        &self,
        owner: &crate::owner::OwnerId,
        account: crate::model::AccountId,
    ) -> crate::error::Result<()> {
        self.store.delete_account(owner, account)
    }
}

/// An account is listed as soon as it is stored, before its password is: a
/// sync started in that moment (a Sync right after the sign-in that added the
/// mailbox) waits for the password and succeeds; before, it found no password
/// and failed as "password needed", which the server answered as a changed
/// mailbox password ("Your mailbox password has changed").
/// An add held while it stores the password (see [`HeldSecrets`]), and a sync
/// of the new account started in that moment.
struct HeldAdd {
    imap: FakeServer,
    _smtp: FakeSmtpServer,
    engine: Scope,
    add: tokio::task::JoinHandle<crate::error::Result<Account>>,
    sync: tokio::task::JoinHandle<crate::error::Result<crate::model::AccountSyncReport>>,
    release: std::sync::mpsc::Sender<()>,
}

async fn held_add(fail: bool) -> HeldAdd {
    let imap = FakeServer::start(FakeConfig::default()).await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
    let dns = FixedDns::new();
    dns.set("imap.example.org", &[local()]);
    dns.set("smtp.example.org", &[local()]);
    let dialer = Dialer::with_resolver(ConnectPolicy::desktop(), Resolver::Fixed(dns));
    let (started_tx, started) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let secrets = Arc::new(HeldSecrets {
        store: crate::secret::MemorySecretStore::new(),
        started: std::sync::Mutex::new(Some(started_tx)),
        release: std::sync::Mutex::new(release_rx),
        fail,
    });
    let engine = Engine::with_secrets(
        Connector::for_tests(TlsSource::Platform, true).with_dialer(dialer.clone()),
        SmtpConnector::for_tests(TlsSource::Platform, true).with_dialer(dialer),
        EngineLimits::default(),
        secrets,
    );
    let mut config = AccountConfig::mailcow("Ada Lovelace", USER, "imap.example.org");
    config.imap = plain("imap.example.org", imap.port);
    config.smtp = plain("smtp.example.org", smtp.port);
    let mut add = tokio::spawn({
        let engine = engine.clone();
        async move { engine.add_account(config, Secret::from(PASSWORD)).await }
    });
    // The account is stored; its password is being stored. Bounded, so an add
    // that fails before it gets there fails the test instead of hanging it.
    let reached =
        tokio::task::spawn_blocking(move || started.recv_timeout(Duration::from_secs(30)).is_ok())
            .await
            .unwrap();
    if !reached {
        let ended = tokio::time::timeout(Duration::from_secs(1), &mut add).await;
        panic!(
            "the add never stored a password: {:?}",
            ended.map(|r| r.map(|r| r.map(drop)))
        );
    }
    let accounts = engine.accounts().await.unwrap();
    assert_eq!(accounts.len(), 1, "the account is listed already");
    let id = accounts[0].id;
    let sync = tokio::spawn({
        let engine = engine.clone();
        async move { engine.sync_account(id).await }
    });
    HeldAdd {
        imap,
        _smtp: smtp,
        engine,
        add,
        sync,
        release,
    }
}

/// The sync does not go on while the password is being stored.
async fn assert_still_waiting(
    sync: &mut tokio::task::JoinHandle<crate::error::Result<crate::model::AccountSyncReport>>,
) {
    let early = tokio::time::timeout(Duration::from_millis(500), &mut *sync).await;
    assert!(
        early.is_err(),
        "the sync ended before the password was stored: {:?}",
        early.map(|r| r.map(|r| r.map(drop)))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_right_after_an_account_is_added_waits_for_its_password() {
    let mut h = held_add(false).await;
    // Before, it failed at once.
    assert_still_waiting(&mut h.sync).await;
    h.release.send(()).unwrap();
    h.add.await.unwrap().unwrap();
    h.sync.await.unwrap().unwrap();
    assert_eq!(
        h.imap.with(|s| s.logins),
        2,
        "the add's check, then the sync"
    );
}

/// The caller of an add goes away (a request whose connection dropped) while
/// the password is being stored: the add still finishes, so the account is not
/// left listed without its password (before, the gate was let go with the
/// dropped caller and the waiting sync found no password).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_add_still_stores_the_password_before_anything_uses_the_account() {
    let mut h = held_add(false).await;
    h.add.abort();
    assert!(h.add.await.unwrap_err().is_cancelled());
    assert_still_waiting(&mut h.sync).await;
    h.release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), h.sync)
        .await
        .expect("the sync ended")
        .unwrap()
        .unwrap();
    assert_eq!(
        h.imap.with(|s| s.logins),
        2,
        "the add's check, then the sync"
    );
    assert_eq!(h.engine.accounts().await.unwrap().len(), 1);
}

/// Storing the password fails: the account is removed again before the
/// waiting sync goes on, so the sync finds no account rather than an account
/// without a password (which the server answers as a changed mailbox password).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_password_store_removes_the_account_before_a_waiting_sync_goes_on() {
    let mut h = held_add(true).await;
    assert_still_waiting(&mut h.sync).await;
    h.release.send(()).unwrap();
    assert!(h.add.await.unwrap().is_err());
    let synced = tokio::time::timeout(Duration::from_secs(30), h.sync)
        .await
        .expect("the sync ended")
        .unwrap();
    assert!(
        matches!(synced, Err(crate::error::Error::NotFound { .. })),
        "{:?}",
        synced.map(drop)
    );
    assert_eq!(h.engine.accounts().await.unwrap().len(), 0);
    assert_eq!(h.imap.with(|s| s.logins), 1, "only the add's check");
}

#[tokio::test]
async fn the_host_records_a_new_account_before_it_is_there_or_it_is_not_added() {
    use std::sync::atomic::{AtomicI64, Ordering};

    let f = setup().await;
    let handle = || f.engine.for_owner(f.engine.owner().clone());
    let mut config = f.account.config.clone();
    config.display_name = "Second".into();

    // The record cannot be written: no account, and no password.
    let id = Arc::new(AtomicI64::new(0));
    let seen = id.clone();
    let refused = handle()
        .before_account_added(move |a| {
            seen.store(a.0, Ordering::SeqCst);
            Err(crate::error::Error::Internal("no record".into()))
        })
        .add_account(config.clone(), Secret::from(PASSWORD))
        .await;
    assert!(refused.is_err());
    let first = id.load(Ordering::SeqCst);
    assert_ne!(first, 0, "called with the new id");
    assert_eq!(handle().accounts().await.unwrap().len(), 1);
    let key = SecretKey::new(
        f.engine.owner().clone(),
        crate::model::AccountId(first),
        SecretKind::ImapPassword,
    );
    assert!(f.engine.secrets_for_tests().get(&key).unwrap().is_none());

    let seen = id.clone();
    let added = handle()
        .before_account_added(move |a| {
            seen.store(a.0, Ordering::SeqCst);
            Ok(())
        })
        .add_account(config, Secret::from(PASSWORD))
        .await
        .unwrap();
    assert_eq!(added.id.0, id.load(Ordering::SeqCst));
    assert_eq!(handle().accounts().await.unwrap().len(), 2);
}
