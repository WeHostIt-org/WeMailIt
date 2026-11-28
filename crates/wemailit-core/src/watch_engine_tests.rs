//! Inbox watching with IMAP IDLE ([`crate::watch`]) against the fake IMAP
//! server (real sockets, so real time, each wait bounded), and the session's
//! IDLE over an in-memory stream on Tokio's paused clock.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time::Instant;

use crate::background::{
    Attempt, BackgroundHost, BackgroundSync, BackgroundSyncConfig, Candidate, CandidatesUnavailable,
};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope, ServerUpdate};
use crate::error::{Error, ErrorCode};
use crate::imap::fake::{FakeConfig, FakeServer, Spec};
use crate::imap::session::{Connector, IdleEnd, IdleTimes, Session};
use crate::model::{Account, AccountId, ActionSelection, FlagChange, Paging};
use crate::secret::{Secret, SecretKind};
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;
use crate::watch::{
    WatchControl, WatchEnd, WatchStopper, Watched, IDLE_QUICK_ENDS, IDLE_REARM, IDLE_SILENCE,
};

/// The longest any one wait here takes.
const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    server: FakeServer,
    smtp: FakeSmtpServer,
    engine: Scope,
    account: Account,
}

async fn setup(config: FakeConfig) -> Fixture {
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig::default()).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits {
            account_checks_per_owner: 100,
            ..EngineLimits::default()
        },
    );
    let mut account_config = AccountConfig::mailcow("Ada", "ada@example.org", "127.0.0.1");
    account_config.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
    account_config.smtp = ServerEndpoint::new("127.0.0.1", smtp.port, TransportSecurity::None);
    let account = engine
        .add_account(account_config, Secret::from(password.as_str()))
        .await
        .unwrap();
    Fixture {
        server,
        smtp,
        engine,
        account,
    }
}

fn with_idle() -> FakeConfig {
    FakeConfig {
        idle: true,
        ..FakeConfig::default()
    }
}

/// A control counting the changes reported, and keeping what each said of
/// WeMailIt's own last change.
fn counted() -> (WatchControl, WatchStopper, Arc<AtomicUsize>) {
    let (control, stopper, changes, _) = recorded();
    (control, stopper, changes)
}

type Owns = Arc<Mutex<Vec<Option<Instant>>>>;

fn recorded() -> (WatchControl, WatchStopper, Arc<AtomicUsize>, Owns) {
    let changes = Arc::new(AtomicUsize::new(0));
    let owns: Owns = Arc::default();
    let (counter, kept) = (changes.clone(), owns.clone());
    let (control, stopper) = WatchControl::new(move |own| {
        kept.lock().unwrap().push(own);
        counter.fetch_add(1, Ordering::SeqCst);
    });
    (control, stopper, changes, owns)
}

/// Waits until `check` holds, at most [`WAIT`].
async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while !check() {
        assert!(std::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Every command a watcher sends: none of them can change the mailbox.
const READ_ONLY: [&str; 8] = [
    "CAPABILITY",
    "STARTTLS",
    "LOGIN",
    "AUTHENTICATE",
    "EXAMINE",
    "IDLE",
    "DONE",
    "LOGOUT",
];

fn verb(command: &str) -> String {
    command
        .split([' ', '"'])
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

impl Fixture {
    fn spawn_watch(
        &self,
        control: WatchControl,
    ) -> tokio::task::JoinHandle<crate::error::Result<WatchEnd>> {
        let engine = self.engine.clone();
        let id = self.account.id;
        tokio::spawn(async move { engine.watch_inbox(id, control).await })
    }

    async fn idling(&self, n: usize) {
        self.server
            .wait_for(&format!("{n} connection(s) in IDLE"), |s| s.idling == n)
            .await;
    }

    async fn inbox_messages(&self) -> usize {
        let folders = self.engine.list_folders(self.account.id).await.unwrap();
        let inbox = folders.iter().find(|f| f.name == "INBOX").unwrap();
        self.engine
            .list_conversations(inbox.id, Paging::first(100))
            .await
            .unwrap()
            .items
            .len()
    }

    async fn end_of(
        &self,
        watch: tokio::task::JoinHandle<crate::error::Result<WatchEnd>>,
    ) -> crate::error::Result<WatchEnd> {
        tokio::time::timeout(WAIT, watch).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn a_watcher_reports_new_mail_sends_only_read_only_commands_and_ends_cleanly() {
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.with(|s| s.commands.clear());
    let (control, stopper, changes) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    // Nothing came since the sync: nothing reported on connecting.
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    // New mail, an expunge and a flag change are each reported.
    f.server
        .add("INBOX", &Spec::new("new@example.org", "Hello"));
    f.server.push_idle("* 1 EXISTS");
    f.server.push_idle("* 1 RECENT");
    until("the new mail was reported", || {
        changes.load(Ordering::SeqCst) == 1
    })
    .await;
    f.server.push_idle("* 1 FETCH (FLAGS (\\Seen))");
    f.server.push_idle("* 1 EXPUNGE");
    until("both changes were reported", || {
        changes.load(Ordering::SeqCst) == 3
    })
    .await;
    // Unrelated untagged lines are not changes.
    f.server.push_idle("* OK Still here");
    stopper.stop();
    assert_eq!(f.end_of(watch).await.unwrap(), WatchEnd::Stopped);
    assert_eq!(changes.load(Ordering::SeqCst), 3);
    let commands = f.server.with(|s| s.commands.clone());
    assert!(commands.iter().any(|c| c == "DONE"), "{commands:?}");
    assert_eq!(commands.last().map(String::as_str), Some("LOGOUT"));
    for command in &commands {
        assert!(
            READ_ONLY.contains(&verb(command).as_str()),
            "the watcher sent {command}"
        );
    }
    assert!(
        commands.iter().any(|c| c.starts_with("EXAMINE")),
        "{commands:?}"
    );
    assert!(!commands.iter().any(|c| c.starts_with("SELECT")));
    assert_eq!(f.server.with(|s| s.idling), 0);
}

#[tokio::test]
async fn without_the_idle_capability_nothing_more_connects() {
    let f = setup(FakeConfig::default()).await;
    // Before any sync nothing is known: no connection.
    let before = f.server.with(|s| s.connections);
    let (control, _stopper, _) = counted();
    let end = f.engine.watch_inbox(f.account.id, control).await.unwrap();
    assert_eq!(end, WatchEnd::NotOffered);
    assert_eq!(f.server.with(|s| s.connections), before);
    // A sync finds no IDLE: still no connection of its own.
    f.engine.sync_account(f.account.id).await.unwrap();
    let after_sync = f.server.with(|s| s.connections);
    let (control, _stopper, _) = counted();
    let end = f.engine.watch_inbox(f.account.id, control).await.unwrap();
    assert_eq!(end, WatchEnd::NotOffered);
    assert_eq!(f.server.with(|s| s.connections), after_sync);
    assert!(f
        .server
        .with(|s| s.commands.iter().all(|c| verb(c) != "IDLE")));
}

#[tokio::test]
async fn a_stop_before_the_watcher_starts_is_a_stop_without_a_connection() {
    // Finding L1: stopped, not "not offered" (which would wait for a sync).
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    let before = f.server.with(|s| s.connections);
    let (control, stopper, _) = counted();
    stopper.stop();
    let end = f.engine.watch_inbox(f.account.id, control).await.unwrap();
    assert_eq!(end, WatchEnd::Stopped);
    assert_eq!(Watched::of(&Ok(end)), Watched::Stopped);
    assert_eq!(f.server.with(|s| s.connections), before);
}

#[tokio::test]
async fn a_refused_password_ends_the_watch_after_one_try() {
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.with(|s| {
        s.login_reply = Some("NO [AUTHENTICATIONFAILED] Authentication failed.".into());
        s.passwords.clear();
    });
    let (control, _stopper, _) = counted();
    let err = tokio::time::timeout(WAIT, f.engine.watch_inbox(f.account.id, control))
        .await
        .unwrap()
        .unwrap_err();
    let mail = f.engine.client_error(&err);
    assert_eq!(mail.code, ErrorCode::AuthenticationFailed, "{err:?}");
    assert_eq!(Watched::of(&Err(mail)), Watched::PasswordRefused);
    assert_eq!(f.server.with(|s| s.passwords.len()), 1, "one sign-in only");
    assert_eq!(f.server.with(|s| s.idles), 0);
}

#[tokio::test]
async fn any_other_answer_to_the_sign_in_waits_for_a_sync() {
    // Finding M2 (security): `NO [UNAVAILABLE]`, `BAD` and the like after the
    // password was sent are not retried from 30 s on.
    for reply in ["NO [UNAVAILABLE] Try again later", "BAD Syntax error"] {
        let f = setup(with_idle()).await;
        f.engine.sync_account(f.account.id).await.unwrap();
        f.server.with(|s| {
            s.login_reply = Some(reply.into());
            s.passwords.clear();
        });
        let (control, _stopper, _) = counted();
        let end = tokio::time::timeout(WAIT, f.engine.watch_inbox(f.account.id, control))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(end, WatchEnd::AwaitSync, "{reply}");
        assert_eq!(Watched::of(&Ok(end)), Watched::AwaitSync);
        assert_eq!(f.server.with(|s| s.passwords.len()), 1, "{reply}");
        assert_eq!(f.server.with(|s| s.idles), 0);
    }
}

#[tokio::test]
async fn a_dropped_connection_ends_the_watch_with_an_error() {
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    let (control, _stopper, _) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    f.server.drop_idle(true);
    let err = f.end_of(watch).await.unwrap_err();
    assert!(matches!(err, Error::Io { .. }), "{err:?}");
    let mail = f.engine.client_error(&err);
    assert_eq!(Watched::of(&Err(mail)), Watched::Failed);
}

#[tokio::test]
async fn mail_that_came_while_no_watcher_was_connected_is_reported_on_connecting() {
    // Finding M1: between the sync and the watcher's EXAMINE, and during a
    // reconnect, mail came; one change is reported once it is connected.
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.add(
        "INBOX",
        &Spec::new("early@example.org", "Before the watcher"),
    );
    let (control, stopper, changes) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    // The connection drops; more mail comes before the next watcher.
    f.server.drop_idle(true);
    f.end_of(watch).await.unwrap_err();
    drop(stopper);
    f.server.drop_idle(false);
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.add(
        "INBOX",
        &Spec::new("gap@example.org", "During the reconnect"),
    );
    let (control, stopper, changes) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    // Synced meanwhile: nothing to report.
    stopper.stop();
    f.end_of(watch).await.unwrap();
    f.engine.sync_account(f.account.id).await.unwrap();
    let (control, stopper, changes) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    stopper.stop();
    f.end_of(watch).await.unwrap();
}

#[tokio::test]
async fn a_change_wemailit_made_itself_is_reported_with_when_it_made_it() {
    // Finding M3: the report says when WeMailIt itself last changed the
    // account's mail, so the loop can wait the gap after it.
    let f = setup(with_idle()).await;
    f.server.add("INBOX", &Spec::new("a@example.org", "One"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let (control, stopper, changes, owns) = recorded();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    let folders = f.engine.list_folders(f.account.id).await.unwrap();
    let inbox = folders.iter().find(|x| x.name == "INBOX").unwrap();
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let before = Instant::now();
    f.engine
        .set_flags(
            ActionSelection {
                folder: inbox.id,
                messages: Vec::new(),
                conversations: page.items.iter().map(|c| c.id).collect(),
            },
            FlagChange {
                seen: Some(true),
                flagged: None,
            },
        )
        .await
        .unwrap();
    // What the server tells the other connection about it.
    f.server.push_idle("* 1 FETCH (FLAGS (\\Seen))");
    until("the flag change was reported", || {
        changes.load(Ordering::SeqCst) == 1
    })
    .await;
    let own = owns.lock().unwrap()[0].expect("WeMailIt's own change is known");
    assert!(own >= before, "{own:?} before {before:?}");
    stopper.stop();
    f.end_of(watch).await.unwrap();
}

#[tokio::test]
async fn a_new_password_its_removal_or_new_servers_restart_and_removal_drops_the_watch() {
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    let password = FakeConfig::default().password;
    // A new password.
    let (control, _stopper, _) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    f.engine
        .set_password(f.account.id, Secret::from(password.as_str()))
        .await
        .unwrap();
    assert_eq!(f.end_of(watch).await.unwrap(), WatchEnd::Restart);
    assert_eq!(f.server.with(|s| s.idling), 0);
    // New servers (the same ones, checked and saved again).
    let (control, _stopper, _) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    let update = f
        .engine
        .update_servers(
            f.account.id,
            f.account.config.imap.clone(),
            f.account.config.smtp.clone(),
            Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert!(matches!(update, ServerUpdate::Saved { .. }), "{update:?}");
    assert_eq!(f.end_of(watch).await.unwrap(), WatchEnd::Restart);
    // ... and until a sync of them found IDLE, nothing connects.
    let (control, _stopper, _) = counted();
    assert_eq!(
        f.engine.watch_inbox(f.account.id, control).await.unwrap(),
        WatchEnd::NotOffered
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    // The password removed.
    let (control, _stopper, _) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    f.engine
        .remove_password(f.account.id, SecretKind::ImapPassword)
        .await
        .unwrap();
    assert_eq!(f.end_of(watch).await.unwrap(), WatchEnd::Restart);
    // Started again it finds no password, and sends none.
    let (control, _stopper, _) = counted();
    let err = f
        .engine
        .watch_inbox(f.account.id, control)
        .await
        .unwrap_err();
    assert_eq!(
        Watched::of(&Err(f.engine.client_error(&err))),
        Watched::Skipped
    );
    f.engine
        .set_password(f.account.id, Secret::from(password.as_str()))
        .await
        .unwrap();

    // Removing the account drops the watcher's connection at once (no
    // waiting on the server) and waits for it.
    let (control, _stopper, _) = counted();
    let watch = f.spawn_watch(control);
    f.idling(1).await;
    f.server.with(|s| s.commands.clear());
    let started = std::time::Instant::now();
    tokio::time::timeout(WAIT, f.engine.remove_account(f.account.id))
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    let err = f.end_of(watch).await.unwrap_err();
    assert_eq!(f.engine.client_error(&err).code, ErrorCode::NotFound);
    f.idling(0).await;
    let commands = f.server.with(|s| s.commands.clone());
    assert!(commands.is_empty(), "{commands:?}");
    drop(f.smtp);
}

#[tokio::test]
async fn a_server_that_keeps_ending_idle_at_once_fails_the_watcher() {
    // Finding L4 (code review): an IDLE the server ends with OK is idled
    // again, but not endlessly.
    let f = setup(with_idle()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.with(|s| {
        s.idle_end_self = true;
        s.passwords.clear();
    });
    let (control, _stopper, _) = counted();
    let err = tokio::time::timeout(WAIT, f.engine.watch_inbox(f.account.id, control))
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&err, Error::Protocol(m) if m.contains("keeps ending IDLE")),
        "{err:?}"
    );
    let idles = f.server.with(|s| s.idles);
    assert_eq!(idles, usize::try_from(IDLE_QUICK_ENDS).unwrap() + 1);
    assert_eq!(f.server.with(|s| s.passwords.len()), 1, "one sign-in");
}

#[tokio::test]
async fn a_server_that_stops_offering_idle_is_not_watched() {
    // The sync saw IDLE (another server behind the same name): the watcher
    // finds none and remembers it, without sending IDLE.
    let f = setup(FakeConfig::default()).await;
    f.engine.sync_account(f.account.id).await.unwrap();
    f.engine.note_idle_for_tests(f.account.id);
    let (control, _stopper, _) = counted();
    let end = f.engine.watch_inbox(f.account.id, control).await.unwrap();
    assert_eq!(end, WatchEnd::NotOffered);
    let (control, _stopper, _) = counted();
    let before = f.server.with(|s| s.connections);
    assert_eq!(
        f.engine.watch_inbox(f.account.id, control).await.unwrap(),
        WatchEnd::NotOffered
    );
    assert_eq!(f.server.with(|s| s.connections), before);
}

#[tokio::test]
async fn watchers_are_capped_per_owner_apart_from_other_connections() {
    let password = FakeConfig::default().password;
    let server = FakeServer::start(with_idle()).await;
    let engine = Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        EngineLimits {
            max_watchers: 4,
            max_watchers_per_owner: 1,
            ..EngineLimits::default()
        },
    );
    let mut ids = Vec::new();
    for name in ["Ada", "Ada Two"] {
        let mut config = AccountConfig::mailcow(name, "ada@example.org", "127.0.0.1");
        config.imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::None);
        let account = engine
            .add_account(config, Secret::from(password.as_str()))
            .await
            .unwrap();
        engine.sync_account(account.id).await.unwrap();
        ids.push(account.id);
    }
    let (control, stopper, _) = counted();
    let first = {
        let engine = engine.clone();
        let id = ids[0];
        tokio::spawn(async move { engine.watch_inbox(id, control).await })
    };
    server.wait_for("one in IDLE", |s| s.idling == 1).await;
    // The owner's second watcher gets no slot, at once.
    let (control, _second, _) = counted();
    let err = tokio::time::timeout(WAIT, engine.watch_inbox(ids[1], control))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(engine.client_error(&err).code, ErrorCode::Busy);
    // A sync still gets its connection beside the watcher.
    engine.sync_account(ids[1]).await.unwrap();
    stopper.stop();
    assert_eq!(
        tokio::time::timeout(WAIT, first)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        WatchEnd::Stopped
    );
}

/// The background loop around a real engine: the first sync finds IDLE, the
/// watcher starts, new mail arrives during IDLE and is synced long before the
/// hourly interval; stopping the loop ends the watcher with `LOGOUT`.
struct EngineHost {
    engine: Scope,
    account: AccountId,
    syncs: AtomicUsize,
    watched: Mutex<Vec<Watched>>,
}

impl BackgroundHost for EngineHost {
    type Key = AccountId;

    fn candidates(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<Candidate<AccountId>>, CandidatesUnavailable>> + Send
    {
        std::future::ready(Ok(vec![Candidate {
            key: self.account,
            group: String::new(),
            ready: true,
            credential: 1,
            interval: None,
        }]))
    }

    async fn sync(&self, key: AccountId) -> Attempt {
        self.syncs.fetch_add(1, Ordering::SeqCst);
        let result = self
            .engine
            .sync_account_in_background(key)
            .await
            .map_err(|e| self.engine.client_error(&e));
        Attempt::of(&result)
    }

    async fn watch(&self, key: AccountId, control: WatchControl) -> Watched {
        let result = self
            .engine
            .watch_inbox(key, control)
            .await
            .map_err(|e| self.engine.client_error(&e));
        let watched = Watched::of(&result);
        self.watched.lock().unwrap().push(watched);
        watched
    }
}

#[tokio::test]
async fn new_mail_during_idle_is_synced_through_the_background_loop() {
    let f = setup(with_idle()).await;
    let host = Arc::new(EngineHost {
        engine: f.engine.clone(),
        account: f.account.id,
        syncs: AtomicUsize::new(0),
        watched: Mutex::new(Vec::new()),
    });
    let mut config = BackgroundSyncConfig::every(Duration::from_hours(1));
    config.first_spread = Duration::ZERO;
    config.watch_debounce = Duration::from_millis(50);
    config.watch_min_gap = Duration::ZERO;
    let sync = BackgroundSync::spawn(host.clone(), config, &tokio::runtime::Handle::current());
    f.idling(1).await;
    assert_eq!(host.syncs.load(Ordering::SeqCst), 1);
    assert_eq!(f.inbox_messages().await, 0);
    f.server
        .add("INBOX", &Spec::new("new@example.org", "Hello"));
    f.server.push_idle("* 1 EXISTS");
    let deadline = std::time::Instant::now() + WAIT;
    while f.inbox_messages().await == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the new mail was never synced"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(host.syncs.load(Ordering::SeqCst), 2);
    // Still one watcher, still idling.
    f.idling(1).await;
    sync.stop().await;
    assert_eq!(f.server.with(|s| s.idling), 0);
    assert!(f
        .server
        .with(|s| s.commands.last().is_some_and(|c| c == "LOGOUT")));
    assert!(host.watched.lock().unwrap().contains(&Watched::Stopped));
}

// ---------------------------------------------------------------------------
// The session's IDLE on Tokio's paused clock
// ---------------------------------------------------------------------------

/// Reads one line the client sent, without CRLF.
async fn line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> String {
    let mut out = String::new();
    reader.read_line(&mut out).await.unwrap();
    out.trim_end().to_owned()
}

fn watch_session() -> (Session, tokio::io::DuplexStream) {
    let (client, server) = tokio::io::duplex(256 * 1024);
    let mut session = Session::over(Box::new(client), &["IMAP4REV1", "IDLE"]);
    session.limit_for_watching();
    (session, server)
}

/// Renewed only at `until` (no silence limit to speak of).
fn times_until(until: Instant) -> IdleTimes {
    IdleTimes {
        until,
        silence: IDLE_REARM * 2,
        start_wait: Duration::from_secs(30),
        done_wait: Duration::from_secs(5),
    }
}

#[tokio::test(start_paused = true)]
async fn idle_is_renewed_every_25_minutes_until_stopped() {
    let (mut session, server) = watch_session();
    let started = Instant::now();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = {
        let seen = seen.clone();
        tokio::spawn(async move {
            let mut server = BufReader::new(server);
            for round in 1..=3 {
                let idle = line(&mut server).await;
                seen.lock().unwrap().push((idle.clone(), started.elapsed()));
                server.get_mut().write_all(b"+ idling\r\n").await.unwrap();
                let done = line(&mut server).await;
                seen.lock().unwrap().push((done, started.elapsed()));
                server
                    .get_mut()
                    .write_all(format!("W{round} OK IDLE done\r\n").as_bytes())
                    .await
                    .unwrap();
            }
        })
    };
    let mut changes = 0;
    for _ in 0..2 {
        let times = times_until(Instant::now() + IDLE_REARM);
        let end = session
            .idle(times, std::future::pending::<()>(), &mut || changes += 1)
            .await
            .unwrap();
        assert_eq!(end, IdleEnd::Rearm);
    }
    // The third is stopped after a minute, and then ended with DONE.
    let end = session
        .idle(
            times_until(Instant::now() + IDLE_REARM),
            tokio::time::sleep(Duration::from_mins(1)),
            &mut || changes += 1,
        )
        .await
        .unwrap();
    assert_eq!(end, IdleEnd::Stopped(()));
    session
        .end_idle(Duration::from_secs(5), &mut || changes += 1)
        .await
        .unwrap();
    script.await.unwrap();
    let seen = seen.lock().unwrap().clone();
    let expected: Vec<(&str, Duration)> = vec![
        ("W1 IDLE", Duration::ZERO),
        ("DONE", IDLE_REARM),
        ("W2 IDLE", IDLE_REARM),
        ("DONE", IDLE_REARM * 2),
        ("W3 IDLE", IDLE_REARM * 2),
        ("DONE", IDLE_REARM * 2 + Duration::from_mins(1)),
    ];
    assert_eq!(seen.len(), expected.len());
    for ((got, at), (want, when)) in seen.iter().zip(expected) {
        assert_eq!(got, want);
        assert!(
            *at >= when && *at < when + Duration::from_secs(1),
            "{want} at {at:?}"
        );
    }
    assert_eq!(changes, 0);
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_is_asked_again_and_a_dead_one_is_noticed_in_minutes() {
    // Finding M2 (code review): a connection that died without a word is
    // noticed after the silence limit, not at the 25-minute renewal.
    let (mut session, server) = watch_session();
    let started = Instant::now();
    let script = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        // `* OK Still here` every 2 minutes keeps it going; then nothing.
        server.get_mut().write_all(b"+ idling\r\n").await.unwrap();
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_mins(2)).await;
            server
                .get_mut()
                .write_all(b"* OK Still here\r\n")
                .await
                .unwrap();
        }
        let done = line(&mut server).await;
        let at = started.elapsed();
        // Dead from here: DONE is never answered.
        tokio::time::sleep(Duration::from_hours(1)).await;
        (done, at)
    });
    let times = IdleTimes {
        until: started + IDLE_REARM,
        silence: IDLE_SILENCE,
        start_wait: Duration::from_secs(30),
        done_wait: Duration::from_secs(5),
    };
    let result = session
        .idle(times, std::future::pending::<()>(), &mut || {})
        .await;
    assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
    let elapsed = started.elapsed();
    let quiet_from = Duration::from_mins(6);
    assert!(
        elapsed >= quiet_from + IDLE_SILENCE
            && elapsed < quiet_from + IDLE_SILENCE + Duration::from_secs(6),
        "{elapsed:?}"
    );
    script.abort();
}

/// A server that accepts IDLE, sends `reply`, and answers a DONE with OK
/// (so a missing check cannot turn into an error through DONE).
fn ending_server(server: tokio::io::DuplexStream, reply: Vec<u8>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        server.get_mut().write_all(b"+ idling\r\n").await.unwrap();
        let _ = server.get_mut().write_all(&reply).await;
        let _ = line(&mut server).await;
        let _ = server.get_mut().write_all(b"W1 OK IDLE done\r\n").await;
        tokio::time::sleep(Duration::from_hours(1)).await;
    })
}

#[tokio::test(start_paused = true)]
async fn an_idle_the_server_ends_with_ok_is_reported_at_once_and_no_fails() {
    for (reply, ok) in [
        (&b"W1 OK IDLE ended by itself\r\n"[..], true),
        (&b"W1 NO IDLE not allowed now\r\n"[..], false),
    ] {
        let (mut session, server) = watch_session();
        let feed = ending_server(server, reply.to_vec());
        let started = Instant::now();
        let result = session
            .idle(
                times_until(started + IDLE_REARM),
                std::future::pending::<()>(),
                &mut || {},
            )
            .await;
        assert!(started.elapsed() < Duration::from_secs(1));
        if ok {
            assert_eq!(result.unwrap(), IdleEnd::ServerEnded);
        } else {
            assert!(
                matches!(
                    result,
                    Err(Error::CommandFailed {
                        command: "IDLE",
                        ..
                    })
                ),
                "{result:?}"
            );
        }
        feed.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_bye_during_idle_fails_it_at_once() {
    let (mut session, server) = watch_session();
    let feed = ending_server(server, b"* BYE shutting down\r\n".to_vec());
    let started = Instant::now();
    let result = session
        .idle(
            times_until(started + IDLE_REARM),
            std::future::pending::<()>(),
            &mut || {},
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        matches!(&result, Err(Error::Io { message, .. }) if message.contains("closed the session")),
        "{result:?}"
    );
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn a_response_over_the_watch_limit_fails_idle_at_once() {
    let (mut session, server) = watch_session();
    // One line longer than the watch limit (64 KiB).
    let long = format!("* OK {}\r\n", "x".repeat(70 * 1024)).into_bytes();
    let feed = ending_server(server, long);
    let started = Instant::now();
    let result = session
        .idle(
            times_until(started + IDLE_REARM),
            std::future::pending::<()>(),
            &mut || {},
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        matches!(&result, Err(Error::Protocol(m)) if m.contains("too large")),
        "{result:?}"
    );
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn changes_before_the_continuation_and_during_done_are_reported() {
    let (mut session, server) = watch_session();
    let feed = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        server
            .get_mut()
            .write_all(b"* 3 EXISTS\r\n+ idling\r\n")
            .await
            .unwrap();
        let _ = line(&mut server).await;
        server
            .get_mut()
            .write_all(b"* 2 EXPUNGE\r\nW1 OK IDLE done\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_hours(1)).await;
    });
    let changes = AtomicUsize::new(0);
    let end = session
        .idle(
            times_until(Instant::now() + IDLE_REARM),
            tokio::time::sleep(Duration::from_mins(1)),
            &mut || {
                changes.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
    assert_eq!(end, IdleEnd::Stopped(()));
    assert_eq!(changes.load(Ordering::SeqCst), 1, "before the +");
    session
        .end_idle(Duration::from_secs(5), &mut || {
            changes.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
    assert_eq!(changes.load(Ordering::SeqCst), 2, "before DONE completed");
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn a_stop_while_the_server_has_not_accepted_idle_ends_it_at_once() {
    // Findings M1 (security) and L2: the stop is seen while waiting for `+`.
    let (mut session, server) = watch_session();
    let feed = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let idle = line(&mut server).await;
        // `+` never comes; anything more the client sends is kept.
        let mut rest = String::new();
        let _ = tokio::time::timeout(Duration::from_mins(10), server.read_line(&mut rest)).await;
        (idle, rest)
    });
    let started = Instant::now();
    let end = session
        .idle(
            times_until(started + IDLE_REARM),
            tokio::time::sleep(Duration::from_secs(1)),
            &mut || {},
        )
        .await
        .unwrap();
    assert_eq!(end, IdleEnd::Stopped(()));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!session.has_idled());
    // Nothing more goes out on that connection: no DONE, no LOGOUT.
    session
        .end_idle(Duration::from_secs(5), &mut || {})
        .await
        .unwrap();
    session.logout().await;
    let (idle, rest) = feed.await.unwrap();
    assert_eq!(idle, "W1 IDLE");
    assert_eq!(rest, "");

    // Without a stop, a server that never sends `+` fails after the wait.
    let (mut session, server) = watch_session();
    let feed = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        tokio::time::sleep(Duration::from_hours(1)).await;
    });
    let started = Instant::now();
    let result = session
        .idle(
            times_until(started + IDLE_REARM),
            std::future::pending::<()>(),
            &mut || {},
        )
        .await;
    assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(31));
    feed.abort();
}

#[tokio::test(start_paused = true)]
async fn a_stop_in_the_middle_of_a_response_drops_the_connection() {
    // Finding L1 (security) / L3: no DONE on a half-read stream.
    let (mut session, server) = watch_session();
    let feed = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        server.get_mut().write_all(b"+ idling\r\n").await.unwrap();
        // Half a response: the rest never comes.
        server
            .get_mut()
            .write_all(b"* 1 FETCH (FLAGS")
            .await
            .unwrap();
        let mut rest = String::new();
        let _ = tokio::time::timeout(Duration::from_mins(10), server.read_line(&mut rest)).await;
        rest
    });
    let started = Instant::now();
    let end = session
        .idle(
            times_until(started + IDLE_REARM),
            tokio::time::sleep(Duration::from_secs(1)),
            &mut || {},
        )
        .await
        .unwrap();
    assert_eq!(end, IdleEnd::Stopped(()));
    assert!(started.elapsed() < Duration::from_secs(2));
    session
        .end_idle(Duration::from_secs(5), &mut || {})
        .await
        .unwrap();
    session.logout().await;
    assert_eq!(feed.await.unwrap(), "", "nothing was sent after IDLE");
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_completes_done_is_cut_off() {
    let (mut session, server) = watch_session();
    let feed = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let _ = line(&mut server).await;
        server.get_mut().write_all(b"+ idling\r\n").await.unwrap();
        let _ = line(&mut server).await;
        // DONE is never answered.
        tokio::time::sleep(Duration::from_hours(1)).await;
    });
    let started = Instant::now();
    let end = session
        .idle(
            times_until(started + IDLE_REARM),
            tokio::time::sleep(Duration::from_millis(10)),
            &mut || {},
        )
        .await
        .unwrap();
    assert_eq!(end, IdleEnd::Stopped(()));
    let result = session.end_idle(Duration::from_secs(5), &mut || {}).await;
    assert!(matches!(result, Err(Error::Timeout(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(6));
    feed.abort();
}
