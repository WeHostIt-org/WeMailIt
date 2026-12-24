//! Engine tests against the in-process fake IMAP server ([`crate::imap::fake`]).

use std::time::Duration;

use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, Scope};
use crate::error::Error;
use crate::imap::conn::{parse_response, MAX_NESTING};
use crate::imap::fake::{
    closed_port, FakeConfig, FakeMailbox, FakeServer, FakeTls, Hold, SearchStyle, Spec, TestCert,
};
use crate::imap::session::{Connector, Unsolicited, MAX_VANISHED_RANGES};
use crate::model::{
    Account, AccountId, Folder, FolderRole, MessageId, MessageSummary, Paging, SearchQuery,
    SyncStrategy,
};
use crate::net::{ConnectPolicy, Dialer};
use crate::owner::OwnerId;
use crate::secret::{Secret, SecretKey, SecretKind};
use crate::smtp::client::SmtpConnector;
use crate::tls::{config_with_roots, TlsSource};

pub(crate) fn imap_key(account: AccountId) -> SecretKey {
    SecretKey::new(OwnerId::local(), account, SecretKind::ImapPassword)
}

pub(crate) fn smtp_key(account: AccountId) -> SecretKey {
    SecretKey::new(OwnerId::local(), account, SecretKind::SmtpPassword)
}

struct Fixture {
    server: FakeServer,
    engine: Scope,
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

/// The text of an opened (cached) body becomes searchable; before, only the
/// preview from the sync is.
#[tokio::test]
async fn opened_bodies_become_searchable() {
    let f = setup(FakeConfig::default()).await;
    let mut spec = Spec::new("long@example.org", "Long Read");
    spec.body = format!("{} zebracrossing at the end", "filler ".repeat(400));
    f.server.add("INBOX", &spec);
    f.engine.sync_account(f.account.id).await.unwrap();
    let found = |text: &'static str| {
        let engine = &f.engine;
        async move { engine.search(SearchQuery::new(text)).await.unwrap().total }
    };
    assert_eq!(found("long read").await, 1);
    assert_eq!(found("filler").await, 1, "the preview");
    assert_eq!(found("zebracrossing").await, 0, "beyond the preview");
    let inbox = f.folder("INBOX").await;
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let message = f
        .engine
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;
    f.engine.fetch_body(message).await.unwrap();
    assert_eq!(found("zebracrossing").await, 1);
    // From the cache again: still found, nothing downloaded.
    f.engine.fetch_body(message).await.unwrap();
    assert_eq!(found("zebracross").await, 1);
}

/// U+0000 in a subject (an encoded word) and in the body text cannot be
/// stored: it becomes U+FFFD, and neither the sync nor caching the body
/// fails (`crate::nul_text`).
#[tokio::test]
async fn nul_in_a_subject_or_body_is_stored_as_a_replacement_character() {
    let f = setup(FakeConfig::default()).await;
    let mut spec = Spec::new("nul@example.org", "=?UTF-8?B?QQBC?=");
    spec.body = format!(
        "before\0after {} zebra\0crossing at the end",
        "filler ".repeat(400)
    );
    f.server.add("INBOX", &spec);
    f.server.add("INBOX", &Spec::new("ok@example.org", "Plain"));
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let new: u32 = report.folders.iter().map(|r| r.new_messages).sum();
    assert_eq!(new, 2, "the whole batch was stored");
    let mut subjects = f.subjects("INBOX").await;
    subjects.sort();
    assert_eq!(subjects, ["A\u{FFFD}B", "Plain"]);
    let inbox = f.folder("INBOX").await;
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let thread = page
        .items
        .iter()
        .find(|c| c.subject.as_deref() == Some("A\u{FFFD}B"))
        .unwrap();
    let snippet = thread.snippet.as_deref().unwrap();
    assert!(snippet.contains("before\u{FFFD}after"), "{snippet}");
    let found = |text: &'static str| {
        let engine = &f.engine;
        async move { engine.search(SearchQuery::new(text)).await.unwrap().total }
    };
    assert_eq!(found("crossing").await, 0, "beyond the preview");
    let message = f.engine.conversation(thread.id).await.unwrap().messages[0].id;
    let body = f.engine.fetch_body(message).await.unwrap();
    assert!(
        body.text.unwrap_or_default().contains('\0'),
        "shown as sent"
    );
    assert_eq!(found("crossing").await, 1, "the cached body was indexed");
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
    assert!(
        matches!(
            err,
            Error::AuthenticationFailed(_) | Error::CredentialsRefused(_)
        ),
        "{err:?}"
    );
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
    assert!(
        matches!(
            err,
            Error::AuthenticationFailed(_) | Error::CredentialsRefused(_)
        ),
        "{err:?}"
    );
    f.engine.remove_account(f.account.id).await.unwrap();
    assert_eq!(f.engine.accounts().await.unwrap(), Vec::<Account>::new());
    assert!(matches!(
        f.engine.remove_account(f.account.id).await,
        Err(Error::NotFound { .. })
    ));
}

// ------------------------------------------------------- hostile or broken servers

impl Fixture {
    async fn uids(&self, name: &str) -> Vec<u32> {
        let folder = self.folder(name).await.id;
        self.engine
            .db_for_tests()
            .call(move |s| s.uids(folder))
            .await
            .unwrap()
    }

    async fn uidnext(&self, name: &str) -> Option<u32> {
        let folder = self.folder(name).await.id;
        self.engine
            .db_for_tests()
            .call(move |s| s.sync_state(folder))
            .await
            .unwrap()
            .uidnext
    }
}

/// A `BODYSTRUCTURE` with `levels` nested multiparts around one text part.
fn nested_bodystructure(levels: usize) -> String {
    format!(
        "{}(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" 10 1){}",
        "(".repeat(levels),
        " \"MIXED\")".repeat(levels)
    )
}

const CHILD_ENV: &str = "WEMAILIT_TEST_CHILD";

/// Runs the ignored test `name` in a child process of this test binary. A stack
/// overflow aborts the whole process, so it must not happen in this one.
fn run_child(name: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            name,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "child test {name} failed ({:?}):\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Finding 1: `imap-proto` recurses once per parenthesis level, so a deeply
/// nested `BODYSTRUCTURE` overflowed the stack and aborted the process (and, since
/// the sync state did not advance, did so on every sync). Runs in a child process
/// on a thread with a small stack.
#[test]
fn deeply_nested_responses_do_not_crash_the_engine() {
    run_child("tests::deep_nesting_child");
}

#[test]
#[ignore = "run in a child process by deeply_nested_responses_do_not_crash_the_engine"]
fn deep_nesting_child() {
    /// Tokio's default worker stack, where the engine parses responses.
    const SMALL_STACK: usize = 2 * 1024 * 1024;
    if std::env::var(CHILD_ENV).as_deref() != Ok("tests::deep_nesting_child") {
        return;
    }
    let thread = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let deep = format!(
                    "* 1 FETCH (UID 7 BODYSTRUCTURE {})\r\n",
                    nested_bodystructure(100_000)
                );
                assert!(parse_response(deep.as_bytes()).is_none());
                // FETCH ( + levels + text part + its parameter list = MAX_NESTING.
                let at_limit = format!(
                    "* 1 FETCH (UID 7 BODYSTRUCTURE {})\r\n",
                    nested_bodystructure(MAX_NESTING - 3)
                );
                assert!(parse_response(at_limit.as_bytes()).is_some());

                // The sync stores the message anyway (fetched again without
                // BODYSTRUCTURE), so one such message cannot block the folder.
                let f = setup(FakeConfig::default()).await;
                seed(&f.server);
                let uid = f
                    .server
                    .add("INBOX", &Spec::new("deep@example.org", "Deep"));
                f.server
                    .set_bodystructure("INBOX", uid, nested_bodystructure(100_000));
                let report = f.engine.sync_account(f.account.id).await.unwrap();
                assert!(report.failed.is_empty(), "{:?}", report.failed);
                assert!(f.subjects("INBOX").await.contains(&"Deep".to_owned()));
                assert_eq!(f.uidnext("INBOX").await, Some(uid + 1));
            });
        })
        .unwrap();
    thread.join().unwrap();
}

/// Finding 2: `VANISHED` before a mailbox is selected (here: during login) is
/// ignored, and ranges are never expanded into UID lists.
#[tokio::test]
async fn vanished_before_select_is_ignored() {
    let config = FakeConfig::default();
    let password = Secret::from(config.password.as_str());
    let server = FakeServer::start(config).await;
    server.with(|s| {
        s.inject
            .push(("AUTHENTICATE".into(), "* VANISHED 1:9000000".into()));
    });
    let connector = Connector::for_tests(TlsSource::Platform, true);
    let mut session = connector
        .connect(&ServerEndpoint::new(
            "127.0.0.1",
            server.port,
            TransportSecurity::None,
        ))
        .await
        .unwrap();
    session.login("ada@example.org", &password).await.unwrap();
    assert_eq!(session.take_unsolicited(), Unsolicited::default());
}

/// Finding 2: a `VANISHED` range is applied to the local UIDs it covers, however
/// large it is; too many ranges fall back to comparing UID lists.
#[tokio::test]
async fn vanished_ranges_apply_to_local_uids_within_a_budget() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    f.server.set_flags("INBOX", 1, &["\\Seen"]);
    f.server.with(|s| {
        s.inject
            .push(("UID FETCH".into(), "* VANISHED 2:4294967295".into()));
    });
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.removed, 2);
    assert_eq!(f.uids("INBOX").await, [1]);

    // More ranges than tracked (none touches a local UID): the UID lists are
    // compared instead, although the message counts match.
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let many: Vec<String> = (0..=MAX_VANISHED_RANGES)
        .map(|i| (100 + 2 * i).to_string())
        .collect();
    f.server.set_flags("INBOX", 1, &["\\Seen"]);
    f.server.with(|s| {
        s.inject
            .push(("UID FETCH".into(), format!("* VANISHED {}", many.join(","))));
    });
    f.clear_commands();
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.removed, 0);
    assert!(
        f.commands().iter().any(|c| c == "UID SEARCH UID 1:3"),
        "{:?}",
        f.commands()
    );
}

/// Finding 5: CONDSTORE servers answer `* SEARCH … (MODSEQ n)` and some servers
/// answer with `ESEARCH`; `imap-proto` parses neither, and the results were lost.
#[tokio::test]
async fn search_with_modseq_or_esearch_finds_all_mail() {
    for style in [SearchStyle::Modseq, SearchStyle::Esearch] {
        let f = setup(FakeConfig {
            qresync: false,
            ..FakeConfig::default()
        })
        .await;
        f.server.with(|s| s.search_style = style);
        seed(&f.server);
        let report = f.engine.sync_account(f.account.id).await.unwrap();
        assert!(report.failed.is_empty(), "{style:?}: {:?}", report.failed);
        let new: u32 = report.folders.iter().map(|r| r.new_messages).sum();
        assert_eq!(new, 4, "{style:?}");
        // The expunge check (count mismatch) goes through the same parser.
        f.server.expunge("INBOX", 2);
        let inbox = f.folder("INBOX").await;
        let report = f.engine.sync_folder(inbox.id).await.unwrap();
        assert_eq!(report.removed, 1, "{style:?}");
        assert_eq!(f.uids("INBOX").await, [1, 3], "{style:?}");
    }
}

/// Finding 5: an unparseable `SEARCH` response fails the sync instead of
/// silently skipping new mail.
#[tokio::test]
async fn unparseable_search_fails_without_advancing() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    f.server
        .with(|s| s.inject.push(("UID SEARCH".into(), "* SEARCH 5 x".into())));
    let err = f.engine.sync_folder(inbox.id).await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    assert_eq!(f.uidnext("INBOX").await, Some(4));
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 1);
}

/// Finding 5: an empty survivor list while the server reports messages must not
/// wipe the local folder.
#[tokio::test]
async fn empty_search_never_wipes_the_folder() {
    let f = setup(FakeConfig {
        qresync: false,
        ..FakeConfig::default()
    })
    .await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    f.server.with(|s| s.search_style = SearchStyle::Empty);
    f.server.expunge("INBOX", 1);
    let err = f.engine.sync_folder(inbox.id).await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    assert_eq!(f.uids("INBOX").await, [1, 2, 3]);
    // Once the server answers properly, the expunge is applied.
    f.server.with(|s| s.search_style = SearchStyle::Plain);
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.removed, 1);
    assert_eq!(f.uids("INBOX").await, [2, 3]);
}

/// Findings 3 and 6: a `FETCH` for a UID that was not requested (here the
/// largest possible UID, with an envelope) is neither stored nor allowed to push
/// the stored `UIDNEXT` past the server's.
#[tokio::test]
async fn unrequested_fetch_is_dropped_and_cannot_stall_new_mail() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.server.with(|s| {
        s.inject.push((
            "UID FETCH".into(),
            "* 9 FETCH (UID 4294967295 FLAGS () ENVELOPE (NIL \"Forged\" NIL NIL NIL NIL \
             NIL NIL NIL \"<forged@x>\") BODY[] {5}\r\nhello)"
                .into(),
        ));
    });
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(f.uids("INBOX").await, [1, 2, 3]);
    assert_eq!(f.uidnext("INBOX").await, Some(4));
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    let inbox = f.folder("INBOX").await;
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 1);
}

/// Finding 8: only the first and the last 50 `References` entries are stored.
#[tokio::test]
async fn references_are_capped() {
    let f = setup(FakeConfig::default()).await;
    let refs: Vec<String> = (0..2000).map(|i| format!("r{i}@example.org")).collect();
    let refs: Vec<&str> = refs.iter().map(String::as_str).collect();
    f.server.add(
        "INBOX",
        &Spec::new("long@example.org", "Re: Long").reply_to("r1999@example.org", &refs),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    let page = f
        .engine
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let conversation = f.engine.conversation(page.items[0].id).await.unwrap();
    let references = &conversation.messages[0].references;
    assert_eq!(references.len(), crate::thread::MAX_REFERENCES + 1);
    assert_eq!(references[0], "r0@example.org");
    assert_eq!(references.last().unwrap(), "r1999@example.org");
}

// ------------------------------------------------------------------- TLS paths

/// `verify_login_within` says how far a failed check got, so a host can count
/// exactly the attempts whose password may have been checked: a rejection and a
/// timeout after the password was sent count, a failure before it was sent and a
/// server that says it cannot check passwords now do not.
#[tokio::test]
async fn password_checks_report_how_far_they_got() {
    use crate::engine::VerifyFailureKind as Kind;
    let cert = TestCert::new(&["127.0.0.1"]);
    let config = FakeConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeConfig::default()
    };
    let (user, password) = (config.user.clone(), config.password.clone());
    let server = FakeServer::start(config).await;
    let engine = tls_engine(&cert);
    let imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::Tls);
    let limit = Some(Duration::from_millis(500));
    let check = |pw: &str| {
        let (engine, imap, user, pw) = (engine.clone(), imap.clone(), user.clone(), pw.to_owned());
        async move {
            engine
                .verify_login_within(&imap, &user, &Secret::from(pw.as_str()), limit)
                .await
                .map_err(|f| f.kind)
        }
    };

    assert_eq!(check(&password).await, Ok(()));
    assert_eq!(check("wrong").await, Err(Kind::Rejected));

    server.with(|s| s.login_reply = Some("NO [UNAVAILABLE] Try again later".into()));
    assert_eq!(check(&password).await, Err(Kind::Unavailable));
    // A NO without a code is a rejection; other codes are not.
    server.with(|s| s.login_reply = Some("NO Login failed".into()));
    assert_eq!(check(&password).await, Err(Kind::Rejected));
    server.with(|s| s.login_reply = Some("NO [SERVERBUG] oops".into()));
    assert_eq!(check(&password).await, Err(Kind::Unavailable));
    server.with(|s| s.login_reply = Some("BAD what".into()));
    assert_eq!(check(&password).await, Err(Kind::Unavailable));
    server.with(|s| s.login_reply = None);

    // The password was sent and the answer never came: it may have been checked.
    server.with(|s| s.hold = Some(Hold::new("AUTHENTICATE")));
    assert_eq!(check("guess").await, Err(Kind::NoAnswer));

    // Nothing listening: the password never left.
    let closed = closed_port();
    let nowhere = ServerEndpoint::new("127.0.0.1", closed, TransportSecurity::Tls);
    let failure = engine
        .verify_login_within(&nowhere, &user, &Secret::from("guess"), limit)
        .await
        .unwrap_err();
    assert_eq!(failure.kind, Kind::BeforeCredentials);
    assert!(!failure.kind.may_have_been_checked());
    assert!(Kind::NoAnswer.may_have_been_checked());
}

/// `probe_imap` finds an IMAP server without sending credentials, and fails
/// where nothing answers.
#[tokio::test]
async fn probing_finds_a_server_without_signing_in() {
    let cert = TestCert::new(&["127.0.0.1"]);
    let config = FakeConfig {
        tls: FakeTls::Implicit(cert.server_config.clone()),
        ..FakeConfig::default()
    };
    let server = FakeServer::start(config).await;
    let engine = tls_engine(&cert);
    let limit = Duration::from_secs(5);
    let imap = ServerEndpoint::new("127.0.0.1", server.port, TransportSecurity::Tls);
    engine.probe_imap(&imap, limit).await.unwrap();
    assert!(
        server.with(|s| s.passwords.is_empty()),
        "no password was offered"
    );

    let closed = closed_port();
    let nowhere = ServerEndpoint::new("127.0.0.1", closed, TransportSecurity::Tls);
    let err = engine.probe_imap(&nowhere, limit).await.unwrap_err();
    assert_eq!(err.code, crate::error::ErrorCode::ConnectionFailed);
}

/// The helper's own promise: refused, and nobody else can take the port meanwhile.
#[tokio::test]
async fn a_closed_port_refuses_connections_and_stays_taken() {
    let port = closed_port();
    let taken = tokio::net::TcpListener::bind(("127.0.0.1", port)).await;
    assert_eq!(taken.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
    let connected = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
    assert_eq!(
        connected.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
}

fn tls_engine(cert: &TestCert) -> Scope {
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
    assert!(matches!(err.cause(), Error::Tls(_)), "{err:?}");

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
    assert!(matches!(err.cause(), Error::Tls(_)), "{err:?}");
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
    assert!(matches!(err.cause(), Error::Insecure(_)), "{err:?}");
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
    assert!(matches!(err.cause(), Error::Insecure(_)), "{err:?}");
    assert!(server.with(|s| s.commands.is_empty()));
}

// ------------------------------------------------- second security review fixes

fn engine_with_limits(limits: EngineLimits) -> Scope {
    Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, false),
        limits,
    )
}

async fn setup_with_limits(limits: EngineLimits) -> Fixture {
    setup_with_engine(engine_with_limits(limits)).await
}

async fn setup_with_engine(engine: Scope) -> Fixture {
    let config = FakeConfig::default();
    let password = config.password.clone();
    let server = FakeServer::start(config).await;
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
    async fn message_at(&self, name: &str, uid: u32) -> MessageSummary {
        let folder = self.folder(name).await.id;
        let page = self
            .engine
            .list_conversations(folder, Paging::first(100))
            .await
            .unwrap();
        for c in page.items {
            let conversation = self.engine.conversation(c.id).await.unwrap();
            if let Some(m) = conversation
                .messages
                .into_iter()
                .find(|m| m.folder_id == folder && m.uid == uid)
            {
                return m;
            }
        }
        panic!("no message {uid} in {name}");
    }

    async fn highestmodseq(&self, name: &str) -> Option<u64> {
        let folder = self.folder(name).await.id;
        self.engine
            .db_for_tests()
            .call(move |s| s.sync_state(folder))
            .await
            .unwrap()
            .highestmodseq
    }

    fn fetch_commands(&self, part: &str) -> usize {
        self.commands()
            .iter()
            .filter(|c| c.starts_with("UID FETCH") && c.contains(part))
            .count()
    }
}

/// Finding 1 (Critical): a sync stalled by a hostile server outlived the removal
/// of its account; the next account got the same id, so the queued sync logged in
/// to the attacker's server with the new account's password, and the stalled one
/// wrote the attacker's folders into the new account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removed_account_cannot_leak_into_a_new_account_with_its_id() {
    let mallory = FakeServer::start(FakeConfig {
        user: "mallory@example.org".into(),
        password: "mallory-Pa55".into(),
        ..FakeConfig::default()
    })
    .await;
    mallory.with(|s| s.mailboxes.push(FakeMailbox::new("Evil", None)));
    let victim_password = "victim-Secret-Pa55";
    let victim_server = FakeServer::start(FakeConfig {
        password: victim_password.into(),
        ..FakeConfig::default()
    })
    .await;
    let engine = Engine::with_connector(Connector::for_tests(TlsSource::Platform, true));

    let mut attacker_config = account_config(mallory.port, TransportSecurity::None, "127.0.0.1");
    attacker_config.email = "mallory@example.org".into();
    let attacker = engine
        .add_account(attacker_config, Secret::from("mallory-Pa55"))
        .await
        .unwrap();

    // The attacker's server stalls the folder list of the next sync.
    let hold = Hold::new("LIST");
    mallory.with(|s| s.hold = Some(hold.clone()));
    let stalled = tokio::spawn({
        let engine = engine.clone();
        async move { engine.sync_account(attacker.id).await }
    });
    hold.reached.notified().await;
    // A second sync does not queue behind it: it is refused at once.
    let queued = engine.sync_account(attacker.id).await;
    assert!(matches!(queued, Err(Error::Busy(_))), "{queued:?}");

    tokio::time::timeout(Duration::from_secs(30), engine.remove_account(attacker.id))
        .await
        .expect("removal is not blocked by the stalled sync")
        .unwrap();
    let victim = engine
        .add_account(
            account_config(victim_server.port, TransportSecurity::None, "127.0.0.1"),
            Secret::from(victim_password),
        )
        .await
        .unwrap();
    hold.release.notify_one();

    let stalled = tokio::time::timeout(Duration::from_secs(30), stalled)
        .await
        .unwrap()
        .unwrap();

    assert_ne!(victim.id, attacker.id, "ids are not reused");
    assert!(
        !mallory.with(|s| s.passwords.iter().any(|p| p == victim_password)),
        "the victim's password reached the attacker's server"
    );
    let folders = engine.list_folders(victim.id).await.unwrap();
    assert!(!folders.iter().any(|f| f.name == "Evil"), "{folders:?}");
    assert_eq!(folders.len(), 6, "{folders:?}");
    assert!(
        matches!(
            stalled,
            Err(Error::NotFound {
                what: "account",
                ..
            })
        ),
        "{stalled:?}"
    );
    // The victim's account works, and nothing of the attacker's is left.
    engine.sync_account(victim.id).await.unwrap();
    assert!(!engine
        .list_folders(victim.id)
        .await
        .unwrap()
        .iter()
        .any(|f| f.name == "Evil"));
    assert!(matches!(
        engine.list_folders(attacker.id).await,
        Err(Error::NotFound { .. })
    ));
    assert_eq!(
        engine.gate_count_for_tests(),
        0,
        "lock entries are cleaned up"
    );
}

/// Finding 1: removing an account deletes every secret of it (the SMTP password
/// too), and a new account never picks up secrets left under its id.
#[tokio::test]
async fn account_secrets_are_removed_and_never_inherited() {
    let f = setup(FakeConfig::default()).await;
    f.engine
        .set_smtp_password(f.account.id, Some(Secret::from("smtp-Pa55")))
        .await
        .unwrap();
    f.engine.remove_account(f.account.id).await.unwrap();
    let secrets = f.engine.secrets_for_tests().clone();
    assert!(secrets.get(&imap_key(f.account.id)).unwrap().is_none());
    assert!(secrets.get(&smtp_key(f.account.id)).unwrap().is_none());

    // A secret store that outlived its database still holds a secret for the id the
    // next account gets.
    let next = AccountId(f.account.id.0 + 1);
    secrets
        .set(&smtp_key(next), Secret::from("stale-Pa55"))
        .unwrap();
    let account = f
        .engine
        .add_account(
            account_config(f.server.port, TransportSecurity::None, "127.0.0.1"),
            Secret::from(FakeConfig::default().password.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(account.id, next);
    assert!(secrets.get(&smtp_key(account.id)).unwrap().is_none());
    assert!(secrets.get(&imap_key(account.id)).unwrap().is_some());
    // Operations on the removed account fail; nothing reaches the new one.
    assert!(matches!(
        f.engine.sync_account(f.account.id).await,
        Err(Error::NotFound { .. })
    ));
    assert!(matches!(
        f.engine.set_password(f.account.id, Secret::from("x")).await,
        Err(Error::NotFound { .. })
    ));
    assert_eq!(f.engine.gate_count_for_tests(), 0);
}

/// Finding 3: more folders than the cap fail the sync clearly and leave the local
/// folders alone.
#[tokio::test]
async fn too_many_folders_fail_the_sync() {
    let f = setup(FakeConfig::default()).await;
    let before = f.folders().await;
    f.server.with(|s| {
        for i in 0..crate::store::MAX_FOLDERS {
            s.mailboxes.push(FakeMailbox::new(&format!("F{i}"), None));
        }
    });
    let err = f.engine.sync_account(f.account.id).await.unwrap_err();
    assert!(err.to_string().contains("folders"), "{err}");
    assert_eq!(f.folders().await, before);
}

/// Finding 9: a folder list without INBOX (here: empty) is refused instead of
/// deleting all local folders and mail.
#[tokio::test]
async fn folder_list_without_inbox_is_refused() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    let before = f.folders().await;
    f.server.with(|s| s.mailboxes.clear());
    let err = f.engine.sync_account(f.account.id).await.unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    assert!(err.to_string().contains("INBOX"), "{err}");
    assert_eq!(f.folders().await, before);
    assert_eq!(f.uids("INBOX").await, [1, 2, 3]);
}

/// Finding 2: unsolicited `FETCH` flag data is bounded (here: too many keywords);
/// dropped data forces a full flag resync instead of being silently lost.
#[tokio::test]
async fn unsolicited_keyword_flood_is_dropped_and_forces_a_flag_resync() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    assert!(f.highestmodseq("INBOX").await.is_some());
    let keywords: Vec<String> = (0..1000).map(|i| format!("k{i}")).collect();
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    f.server.with(|s| {
        s.inject.push((
            "UID SEARCH".into(),
            format!("* 1 FETCH (UID 1 FLAGS (\\Seen {}))", keywords.join(" ")),
        ));
    });
    let inbox = f.folder("INBOX").await;
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 1);
    let m = f.message_at("INBOX", 1).await;
    assert!(m.flags.keywords.is_empty(), "{}", m.flags.keywords.len());
    assert!(!m.flags.seen);
    assert_eq!(
        f.highestmodseq("INBOX").await,
        None,
        "flags resync next time"
    );
    // The next sync fetches all flags and records the mod-sequence again.
    f.clear_commands();
    f.engine.sync_folder(inbox.id).await.unwrap();
    assert!(f
        .commands()
        .iter()
        .any(|c| c.starts_with("UID FETCH 1:") && !c.contains("CHANGEDSINCE")));
    assert!(f.highestmodseq("INBOX").await.is_some());
}

/// Finding 2: a server that answers a batch with none of the requested messages
/// is not asked for every further batch in the same sync.
#[tokio::test]
async fn fetch_new_stops_when_a_batch_returns_nothing() {
    let f = setup(FakeConfig::default()).await;
    for i in 0..450 {
        f.server
            .add("INBOX", &Spec::new(&format!("m{i}@example.org"), "Bulk"));
    }
    f.server.with(|s| s.omit_fetch_envelopes = true);
    f.clear_commands();
    let inbox = f.folder("INBOX").await;
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 0);
    assert!(report.partial);
    assert_eq!(f.fetch_commands("ENVELOPE"), 1);
    assert_eq!(f.uidnext("INBOX").await, Some(1));
    f.server.with(|s| s.omit_fetch_envelopes = false);
    let report = f.engine.sync_folder(inbox.id).await.unwrap();
    assert_eq!(report.new_messages, 450);
    assert!(!report.partial);
}

/// Finding 7: a `FETCH` response with two `UID` items (one to pass the filter, one
/// to be stored) fails the command instead of being interpreted either way.
#[tokio::test]
async fn fetch_response_with_two_uids_fails_the_folder() {
    let f = setup(FakeConfig::default()).await;
    seed(&f.server);
    f.engine.sync_account(f.account.id).await.unwrap();
    f.server.add("INBOX", &Spec::new("e@example.org", "New"));
    f.server.with(|s| {
        s.inject.push((
            "UID FETCH".into(),
            "* 9 FETCH (UID 4 UID 4294967295 FLAGS () ENVELOPE (NIL \"Forged\" NIL NIL NIL \
             NIL NIL NIL NIL \"<forged@x>\"))"
                .into(),
        ));
    });
    let inbox = f.folder("INBOX").await;
    let err = f.engine.sync_folder(inbox.id).await.unwrap_err();
    assert!(err.to_string().contains("more than one UID"), "{err}");
    assert_eq!(f.uids("INBOX").await, [1, 2, 3]);
    assert_eq!(f.uidnext("INBOX").await, Some(4));
}

/// Finding 5: with the time budget used up, a sync stores one batch per folder,
/// reports the rest as partial or deferred, and the next sync continues.
#[tokio::test]
async fn sync_budget_defers_work_to_the_next_sync() {
    let f = setup_with_limits(EngineLimits {
        sync_budget: Duration::ZERO,
        ..EngineLimits::default()
    })
    .await;
    for i in 0..250 {
        f.server
            .add("INBOX", &Spec::new(&format!("m{i}@example.org"), "Bulk"));
    }
    f.server
        .add("Sent", &Spec::new("s@example.org", "Sent one"));
    let report = f.engine.sync_account(f.account.id).await.unwrap();
    let inbox = f.folder("INBOX").await;
    assert_eq!(report.folders.len(), 1);
    assert_eq!(report.folders[0].folder_id, inbox.id);
    assert!(report.folders[0].partial);
    assert_eq!(report.folders[0].new_messages, 200);
    let sent = f.folder("Sent").await;
    assert!(report.deferred.contains(&sent.id), "{:?}", report.deferred);
    assert_eq!(f.uidnext("INBOX").await, Some(201));

    let report = f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(report.folders[0].new_messages, 50);
    assert!(!report.folders[0].partial);
    assert_eq!(f.uids("INBOX").await.len(), 250);
}

/// Finding 5: a sync is aborted after the hard time limit, releasing the account.
///
/// The limit is long and the clock is moved past it once the server is known to
/// hold the sync up, so a slow machine cannot stop the sync that must succeed.
/// The limit stays below the 60 s the product's own connector waits for an answer
/// (the one for tests waits 10 s), so only the sync's limit can end the held one.
#[tokio::test]
async fn sync_has_a_hard_time_limit() {
    const LIMIT: Duration = Duration::from_secs(50);
    let mut connector = Connector::default().with_dialer(Dialer::new(ConnectPolicy::desktop()));
    connector.allow_plaintext = true;
    let f = setup_with_engine(Engine::with_limits(
        connector,
        SmtpConnector::for_tests(TlsSource::Platform, false),
        EngineLimits {
            sync_budget: Duration::ZERO,
            sync_timeout: LIMIT,
            ..EngineLimits::default()
        },
    ))
    .await;
    let hold = Hold::new("SELECT");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let started = tokio::time::Instant::now();
    let running = tokio::spawn({
        let (engine, account) = (f.engine.clone(), f.account.id);
        async move { engine.sync_account(account).await }
    });
    tokio::time::timeout(LIMIT, hold.reached.notified())
        .await
        .expect("the sync reaches the server");
    assert!(!running.is_finished(), "the server holds the sync up");

    tokio::time::pause();
    tokio::time::advance(LIMIT).await;
    tokio::time::resume();
    let err = tokio::time::timeout(Duration::from_secs(30), running)
        .await
        .expect("the sync time limit applies")
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(err, Error::Timeout(what) if what.contains("time limit reached")),
        "{err:?}"
    );
    assert!(started.elapsed() >= LIMIT);

    // The account is free again: the next sync runs to its end.
    hold.release.notify_one();
    f.engine.sync_account(f.account.id).await.unwrap();
}

/// Finding 6: bodies above the size limit are not downloaded, and downloads per
/// account are limited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn body_downloads_are_bounded() {
    let f = setup_with_limits(EngineLimits {
        max_body_size: 1000,
        max_body_fetches_per_account: 1,
        ..EngineLimits::default()
    })
    .await;
    seed(&f.server);
    f.server.add(
        "INBOX",
        &Spec {
            body: "x".repeat(5000),
            ..Spec::new("big@example.org", "Big")
        },
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let logins = f.server.with(|s| s.logins);
    let big = f.message_at("INBOX", 4).await;
    let err = f.engine.fetch_body(big.id).await.unwrap_err();
    assert!(
        matches!(err, Error::BodyTooLarge { limit: 1000, .. }),
        "{err:?}"
    );
    assert_eq!(f.server.with(|s| s.logins), logins, "nothing downloaded");

    // One download at a time for this account.
    let first = f.message_at("INBOX", 1).await;
    let second = f.message_at("INBOX", 2).await;
    let hold = Hold::new("EXAMINE");
    f.server.with(|s| s.hold = Some(hold.clone()));
    let a = tokio::spawn({
        let engine = f.engine.clone();
        async move { engine.fetch_body(first.id).await }
    });
    hold.reached.notified().await;
    let b = tokio::spawn({
        let engine = f.engine.clone();
        async move { engine.fetch_body(second.id).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        f.server.with(|s| s.logins),
        logins + 1,
        "the second download waits"
    );
    hold.release.notify_one();
    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();
    assert_eq!(f.server.with(|s| s.logins), logins + 2);
}

/// Finding 8: an unmarked `Spam` folder on a SPECIAL-USE server is still treated
/// as Junk, so its messages cannot join Inbox threads.
#[tokio::test]
async fn unmarked_spam_folder_is_junk() {
    let f = setup(FakeConfig::default()).await;
    f.server
        .with(|s| s.mailboxes.push(FakeMailbox::new("Spam", None)));
    seed(&f.server);
    f.server.add(
        "Spam",
        &Spec::new("evil@example.org", "Re: Plan").reply_to("a@example.org", &["a@example.org"]),
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    assert_eq!(f.folder("Spam").await.role, Some(FolderRole::Junk));
    let spam = f.message_at("Spam", 1).await;
    let inbox = f.message_at("INBOX", 1).await;
    assert_ne!(spam.conversation_id, inbox.conversation_id);
}

// ------------------------------------------------------------- attachments

/// A message with attachments in several encodings, a nested multipart, an inline
/// image and file names a sender may use to attack a client.
fn attachments_message() -> Vec<u8> {
    let long_name = format!("{}.txt", "l".repeat(300));
    format!(
        "From: Bob <bob@example.org>\r\n\
To: ada@example.org\r\n\
Subject: Files\r\n\
Date: Mon, 03 Jun 2024 10:00:00 +0000\r\n\
Message-ID: <files@example.org>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\
\r\n\
--outer\r\n\
Content-Type: multipart/alternative; boundary=\"alt\"\r\n\
\r\n\
--alt\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
See the files.\r\n\
--alt\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>See the files.</p>\r\n\
--alt--\r\n\
--outer\r\n\
Content-Type: application/pdf; name=\"report.pdf\"\r\n\
Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQK\r\n\
--outer\r\n\
Content-Type: text/csv; charset=utf-8\r\n\
Content-Disposition: attachment; filename*=UTF-8''Gr%C3%BC%C3%9Fe.csv\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
a;b=0D=0A=C3=A4;=3D=\r\n\
x\r\n\
--outer\r\n\
Content-Type: multipart/mixed; boundary=\"inner\"\r\n\
\r\n\
--inner\r\n\
Content-Type: text/html; name=\"../../etc/passwd\"\r\n\
Content-Disposition: attachment; filename=\"../../etc/passwd\"\r\n\
\r\n\
<script>alert(1)</script>\r\n\
--inner\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename*=UTF-8''evil%0D%0AX-Header%3A%201.txt\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
AAEC/w==\r\n\
--inner--\r\n\
--outer\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Disposition: attachment; filename=\"{long_name}\"\r\n\
\r\n\
long\r\n\
--outer\r\n\
Content-Type: image/png\r\n\
Content-Disposition: inline; filename=\"logo.png\"\r\n\
Content-ID: <logo@example.org>\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0K\r\n\
--outer--\r\n"
    )
    .into_bytes()
}

/// The fixture with [`attachments_message`] synced into INBOX; returns its id.
async fn with_attachments(f: &Fixture) -> MessageId {
    let uid = f.server.add_raw("INBOX", &attachments_message());
    f.engine.sync_account(f.account.id).await.unwrap();
    f.message_at("INBOX", uid).await.id
}

#[tokio::test]
async fn attachments_are_decoded_from_one_download_without_marking_read() {
    let f = setup(FakeConfig::default()).await;
    let id = with_attachments(&f).await;
    let unread = f.folder("INBOX").await.unread_count;
    let logins = f.server.with(|s| s.logins);
    f.clear_commands();

    // Without the body read first: downloaded once and cached.
    let pdf = f.engine.fetch_attachment(id, 0).await.unwrap();
    assert_eq!(f.server.with(|s| s.logins), logins + 1);
    assert_eq!(pdf.filename.as_deref(), Some("report.pdf"));
    assert_eq!(pdf.content_type, "application/pdf");
    assert_eq!(pdf.data, b"%PDF-1.4\n");
    assert!(
        !format!("{pdf:?}").contains("PDF-1.4"),
        "no content in Debug"
    );

    // The body lists them with the same indexes; everything else is from the cache.
    let body = f.engine.fetch_body(id).await.unwrap();
    let names: Vec<Option<&str>> = body
        .attachments
        .iter()
        .map(|a| a.filename.as_deref())
        .collect();
    let long_name = format!("{}.txt", "l".repeat(300));
    assert_eq!(
        names,
        [
            Some("report.pdf"),
            Some("Grüße.csv"),
            Some("../../etc/passwd"),
            Some("evil\r\nX-Header: 1.txt"),
            Some(long_name.as_str()),
        ]
    );
    for a in &body.attachments {
        let content = f.engine.fetch_attachment(id, a.index).await.unwrap();
        assert_eq!(content.index, a.index);
        assert_eq!(
            content.filename, a.filename,
            "names are passed on untouched"
        );
        assert_eq!(content.content_type, a.content_type);
        assert_eq!(u64::try_from(content.data.len()).unwrap(), a.size);
    }
    // Quoted-printable, soft line break and all.
    let csv = f.engine.fetch_attachment(id, 1).await.unwrap();
    assert_eq!(csv.data, "a;b\r\nä;=x".as_bytes());
    // Inside the nested multipart: the HTML is handed out as data, never rendered.
    let html = f.engine.fetch_attachment(id, 2).await.unwrap();
    assert_eq!(html.content_type, "text/html");
    assert_eq!(html.data, b"<script>alert(1)</script>");
    assert_eq!(
        f.engine.fetch_attachment(id, 3).await.unwrap().data,
        [0, 1, 2, 255]
    );

    assert_eq!(f.server.with(|s| s.logins), logins + 1, "one download");
    let commands = f.commands();
    assert!(
        commands.iter().any(|c| c.contains("BODY.PEEK[]")),
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| c.contains(" STORE ") || c.starts_with("STORE")),
        "nothing changed on the server"
    );
    assert_eq!(f.folder("INBOX").await.unread_count, unread);
    assert!(!f.engine.message(id).await.unwrap().flags.seen);
}

#[tokio::test]
async fn a_missing_attachment_is_not_found() {
    let f = setup(FakeConfig::default()).await;
    let id = with_attachments(&f).await;
    // The inline image is part of the body, not an attachment.
    for index in [5, 6, u32::MAX] {
        let err = f.engine.fetch_attachment(id, index).await.unwrap_err();
        assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
    }
    let err = f
        .engine
        .fetch_attachment(MessageId(9_999), 0)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
    // A message without attachments.
    let uid = f
        .server
        .add("INBOX", &Spec::new("plain@example.org", "Plain"));
    f.engine.sync_account(f.account.id).await.unwrap();
    let plain = f.message_at("INBOX", uid).await;
    let err = f.engine.fetch_attachment(plain.id, 0).await.unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn attachments_above_the_limit_are_refused() {
    let f = setup_with_limits(EngineLimits {
        max_attachment_download_size: 9,
        max_body_size: 4000,
        ..EngineLimits::default()
    })
    .await;
    let id = with_attachments(&f).await;
    // 9 bytes: exactly the limit.
    assert_eq!(
        f.engine.fetch_attachment(id, 0).await.unwrap().data.len(),
        9
    );
    // The long name's part (4 bytes) is fine; the HTML (25 bytes) is not.
    assert!(f.engine.fetch_attachment(id, 4).await.is_ok());
    let err = f.engine.fetch_attachment(id, 2).await.unwrap_err();
    assert!(
        matches!(err, Error::AttachmentTooLarge { size: 25, limit: 9 }),
        "{err:?}"
    );
    assert_eq!(
        crate::error::MailError::from_internal(&err, false).code,
        crate::error::ErrorCode::TooLarge
    );
    // A message above the download limit is not downloaded at all.
    let uid = f.server.add(
        "INBOX",
        &Spec {
            body: "x".repeat(5000),
            ..Spec::new("big@example.org", "Big").with_attachment()
        },
    );
    f.engine.sync_account(f.account.id).await.unwrap();
    let big = f.message_at("INBOX", uid).await;
    let logins = f.server.with(|s| s.logins);
    let err = f.engine.fetch_attachment(big.id, 0).await.unwrap_err();
    assert!(
        matches!(err, Error::BodyTooLarge { limit: 4000, .. }),
        "{err:?}"
    );
    assert_eq!(f.server.with(|s| s.logins), logins, "nothing downloaded");
}
